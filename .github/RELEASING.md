# Windows x64 server releases

Pushing a version tag such as `v1.2.3` starts the Windows release workflow.
To retry a build, run the workflow manually with the existing tag.
A suffix such as `-rc.1` marks a prerelease. The publishing job checks that
the tag still points at the commit used for the build.

Before tagging, publish the exact `d2-proto` and `casc-reader-rs` revisions
pinned in `Cargo.toml`. The build checks out both repositories with read
access. For a private `d2-proto` checkout, set the Actions secret
`D2_READ_TOKEN` to a token with Contents read access to that repository.
Only the publishing job receives Contents write access.

Run the relevant server tests and `python scripts/test_package_windows.py`
before tagging. The release workflow builds the MSVC server, packages it
and verifies the archive checksum. The ZIP contains the executable, `REVISION`,
`server-stage.json` and `licenses/d2-server/` at its root. The manifest uses
`d2-server-stage/1` and records the three commits and SHA-256 digests of the
executable and each license file. Game data and saves are excluded.

Download both release assets into an empty folder. Verify the archive before
extracting it and check the extracted revision against the expected tag commit.

```powershell
$zip = 'd2-server-windows-x64.zip'
$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant()
if ((Get-Content -Raw -LiteralPath "$zip.sha256").Trim() -cne "$hash  $zip") {
    throw 'Server archive checksum mismatch'
}
Expand-Archive -LiteralPath $zip -DestinationPath server
Get-Content server/REVISION
```
