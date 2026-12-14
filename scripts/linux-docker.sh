#!/bin/sh
# Run the d2-server suite or the native E2E check natively on Linux inside Docker
# (official rust image pinned to rust-toolchain.toml), from a Windows or Linux host.
#
#   scripts/linux-docker.sh suite [extra libtest args]   full suite, ignored cases included
#   scripts/linux-docker.sh e2e   [extra libtest args]   scripts/native-e2e.sh
#   scripts/linux-docker.sh build                        compile every target, run nothing
#   scripts/linux-docker.sh clean                        remove the containers and volumes
#
# Environment: D2_DATA (installed Diablo II directory, default the Windows install path),
# LANE (container and volume prefix, default d2-linux). The checkout is only read.
#
# Incremental builds: cargo decides freshness from source mtimes. With the checkout and the
# target directory bind-mounted from Windows through Docker Desktop, every run took minutes
# before cargo finished, and an edit rebuilt far more than needed. The script therefore
# copies the checkout (the crate, rust-toolchain.toml and .cargo/config.toml) and the sibling
# checkouts ../d2-proto and ../casc-reader-rs (the .cargo/config.toml patches of the d2-proto
# and casc-reader-rs pins) with their mtimes into the test container's own filesystem at the
# same paths on every run, and keeps the cargo target directory in the named volume
# $LANE-target. An unchanged checkout rebuilds nothing; an edited file rebuilds
# only the units that depend on it. The copy goes in as a gzip tar through `docker cp`
# (streaming it through `docker run -i` was 25 times slower on Docker Desktop) and lives
# and dies with the container, so deleted and renamed files never linger.
#
# The three archives the host opens (Patch_D2.mpq, d2exp.mpq, d2data.mpq) are copied once into
# the named volume $LANE-data and read from there: reading them through Docker Desktop's file
# sharing made server startup exceed the tests' 30 s readiness budget under load. The test
# container refreshes a staged archive whose size differs before it runs cargo.
# D2_DATA_STAGE=0 mounts D2_DATA read-only at the data path instead.
# The crate download caches go to the named volumes $LANE-cargo and $LANE-cargo-git (a
# bind-mounted registry stalled Docker Desktop's file sharing while cargo wrote crate files).
# Realm tests start their own in-process loopback store, so no sidecar container is needed.
set -eu

MODE=${1:-suite}
[ $# -gt 0 ] && shift
LANE=${LANE:-d2-linux}
D2_DATA=${D2_DATA:-C:/Program Files (x86)/Diablo II}
IMAGE=rust:1.99.1-bookworm
export MSYS_NO_PATHCONV=1

cd "$(dirname "$0")/.."

if [ "$MODE" = clean ]; then
    docker rm -f "$LANE-test" >/dev/null 2>&1 || true
    docker volume rm "$LANE-cargo" "$LANE-cargo-git" "$LANE-data" "$LANE-target" \
        >/dev/null 2>&1 || true
    exit 0
fi

case "$MODE" in
    suite) COMMAND='cargo test --release --locked --no-fail-fast --all-targets -- --include-ignored --test-threads=1 "$@"' ;;
    e2e) COMMAND='sh scripts/native-e2e.sh "$@"' ;;
    build) COMMAND='cargo test --release --locked --all-targets --no-run' ;;
    *) echo "usage: $0 suite|e2e|build|clean [libtest args]" >&2; exit 2 ;;
esac

# Refresh the staged copy when a source archive's size differs (case-insensitive names).
STAGE='
    for want in patch_d2.mpq d2exp.mpq d2data.mpq; do
        src=$(find /from -maxdepth 1 -type f -iname "$want" | head -n 1)
        [ -n "$src" ] || continue
        name=$(basename "$src")
        if [ "$(stat -c %s "$src")" != "$(stat -c %s "/d2/$name" 2>/dev/null)" ]; then
            cp "$src" "/d2/$name.part" && mv "/d2/$name.part" "/d2/$name"
        fi
    done'

create() {
    docker create --name "$LANE-test" \
        -v "$LANE-target:/target" \
        -v "$LANE-cargo:/usr/local/cargo/registry" \
        -v "$LANE-cargo-git:/usr/local/cargo/git" \
        -e CARGO_TARGET_DIR=/target/build -e D2_SERVER_TEST_DATA=/d2 \
        -w /work "$@" >/dev/null
}
if [ "${D2_DATA_STAGE:-1}" != 0 ]; then
    create -v "$D2_DATA:/from:ro" -v "$LANE-data:/d2" \
        "$IMAGE" sh -c "set -e; $STAGE; cd /work/d2-server; $COMMAND" sh "$@"
else
    create -v "$D2_DATA:/d2:ro" \
        "$IMAGE" sh -c "set -e; cd /work/d2-server; $COMMAND" sh "$@"
fi
trap 'docker rm -f "$LANE-test" >/dev/null 2>&1 || true' EXIT
trap 'exit 130' INT TERM

# The pax format keeps nanosecond mtimes. .cargo/config.toml sets build.target = "host-tuple"
# as in a checkout build. Every archive entry is named d2-server/..., whatever the checkout
# folder is called.
tar --format=pax \
    --exclude=./.git \
    --exclude=./target \
    --transform='s,^\.,d2-server,' \
    -cf - . |
    gzip -1 | docker cp - "$LANE-test:/work"
# The d2-proto crates come from the sibling checkout d2-proto (the .cargo/config.toml
# patch of the pin: ../d2-proto/...), copied the same way to /work/d2-proto.
tar --format=pax \
    --exclude=./.git \
    --exclude=./target \
    --transform='s,^\.,d2-proto,' \
    -C ../d2-proto -cf - . |
    gzip -1 | docker cp - "$LANE-test:/work"
# The casc-reader crate comes from the sibling checkout casc-reader-rs (the .cargo/config.toml
# patch of the pin: ../casc-reader-rs), copied the same way to /work/casc-reader-rs.
tar --format=pax \
    --exclude=./.git \
    --exclude=./target \
    --transform='s,^\.,casc-reader-rs,' \
    -C ../casc-reader-rs -cf - . |
    gzip -1 | docker cp - "$LANE-test:/work"

status=0
docker start -a "$LANE-test" || status=$?
exit "$status"
