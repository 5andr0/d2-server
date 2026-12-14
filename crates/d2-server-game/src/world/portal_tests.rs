//! TCP round trip through a scroll portal from the Blood Moor to the Rogue Encampment and back.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use d2_gs::{d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s, s2c_frame_len}, skill_casts::CastPacket};

use super::{
    generated::{MOOR_LEVEL, TOWN_LEVEL, World, WorldSource},
    host::{PortalStep, WorldHost, WorldReport, serve_world},
    tests::{GAME, WALKER_INTRO, installed, logon, path_to, plan, run_to, start, waypoints, world_client},
};

const UNIT_OBJECT: u8 = 2;
const TOWN_PORTAL: u16 = 0x3b;

/// On receiving a new portal with its own name in 0x82, the scripted client runs to it and sends
/// 0x13. Repeat for the return portal.
fn portal_client(mut wire: TcpStream, script: Vec<u8>, name: &[u8]) -> Vec<u8> {
    wire.write_all(&script).unwrap();
    let mut received = Vec::new();
    let mut parsed = 2;
    let mut objects: HashMap<u32, [u16; 2]> = HashMap::new();
    let mut operated: Vec<u32> = Vec::new();
    let mut chunk = vec![0u8; 1 << 16];
    loop {
        let read = wire.read(&mut chunk).unwrap();
        if read == 0 {
            break;
        }
        received.extend_from_slice(&chunk[..read]);
        while received.len() > parsed {
            let size = match s2c_frame_len(&received[parsed..]) {
                FrameLen::Complete(size) if parsed + size <= received.len() => size,
                FrameLen::Complete(_) | FrameLen::Incomplete => break,
                FrameLen::Unsupported => panic!("unframable server packet {:02x?}", &received[parsed..received.len().min(parsed + 16)]),
            };
            let packet = received[parsed..parsed + size].to_vec();
            parsed += size;
            match ServerMessage::decode(&packet) {
                Ok(ServerMessage::WorldObject(object)) if object.unit_type == UNIT_OBJECT => {
                    objects.insert(object.unit_id, [object.x, object.y]);
                }
                Ok(ServerMessage::PortalOwner(owner))
                    if owner.owner_name.split(|&b| b == 0).next() == Some(name)
                        && operated.len() < 2
                        && !operated.contains(&owner.portal_id) =>
                {
                    let at = objects[&owner.portal_id];
                    operated.push(owner.portal_id);
                    let mut reply = run_to(at[0], at[1]);
                    reply.push(0x13);
                    reply.extend_from_slice(&u32::from(UNIT_OBJECT).to_le_bytes());
                    reply.extend_from_slice(&owner.portal_id.to_le_bytes());
                    wire.write_all(&reply).unwrap();
                }
                _ => {}
            }
        }
    }
    received
}

fn serve_portal(config: WorldHost, script: Vec<u8>, name: &'static [u8], world: World<'_>) -> (Vec<u8>, WorldReport) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::scope(|scope| {
        let wire = TcpStream::connect(address).unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(600))).unwrap();
        let reader = scope.spawn(move || portal_client(wire, script, name));
        let report = serve_world(&listener, &config, world).unwrap();
        (reader.join().unwrap(), report)
    })
}

fn split(stream: &[u8]) -> Vec<ServerMessage> {
    assert_eq!(&stream[..2], &[0xAF, 0x00], "raw handshake");
    let mut rest = &stream[2..];
    let mut out = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(size) = s2c_frame_len(rest) else { panic!("unsplittable server packet") };
        if let Ok(message) = ServerMessage::decode(&rest[..size]) {
            out.push(message);
        }
        rest = &rest[size..];
    }
    out
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_town_portal_takes_the_player_to_town_and_back() {
    let planner = plan();
    let tree = planner.bfs(planner.start);
    let first_moor_depth = tree.iter().filter(|(at, _)| planner.level(**at) == Some(MOOR_LEVEL)).map(|(_, &(_, d))| d).min().unwrap();
    let goal = *tree
        .iter()
        .filter(|(at, _)| planner.level(**at) == Some(MOOR_LEVEL))
        .min_by_key(|&(at, &(_, depth))| ((depth as i64 - i64::from(first_moor_depth) - 40).abs(), *at))
        .unwrap()
        .0;
    let outward = path_to(&tree, goal);
    let points = waypoints(&outward);

    let mut data = installed();
    let (source, stage) = WorldSource::load(&mut data).unwrap();
    let world = World::new(&source, stage, start(), GAME).unwrap();
    let mut walker = world_client(1, b"Walker", planner.start, points.len(), WALKER_INTRO);
    walker.portal = vec![PortalStep::Scroll, PortalStep::Walk, PortalStep::Operate, PortalStep::Walk, PortalStep::Operate];
    let guid = walker.client.guid;
    let config = WorldHost { clients: vec![walker], frames: 900 + 3 * outward.len() as u32, quests: None };
    let mut script = logon(b"Walker");
    for point in &points {
        script.extend(run_to(point[0] as u16, point[1] as u16));
    }
    // The Town Portal scroll stands in as a 0x20 UseItem.
    script.extend(ClientMessage::UseItem(c2s::UseItem { item_id: 0x99, x: 0, y: 0 }).encode());
    let (stream, report) = serve_portal(config, script, b"Walker", world);
    let summary = format!(
        "{} frames, {} walks, portal {:#?}, relocations {:?}, drlg sends {:?}, objects left {:?}",
        report.frames,
        report.walks.len(),
        report.portal,
        report.relocations,
        report.drlg_sends,
        report.objects
    );
    eprintln!("{summary}");

    // The scroll in the Blood Moor, then the field portal into town, then the town portal back.
    assert_eq!(report.portal.len(), 3, "{summary}");
    let scroll = &report.portal[0];
    assert_eq!(scroll.step, PortalStep::Scroll);
    let [field, town] = scroll.objects[..] else { panic!("the scroll made a pair\n{summary}") };
    let into_town = &report.portal[1];
    let back = &report.portal[2];
    assert_eq!((into_town.step, into_town.objects.clone()), (PortalStep::Operate, vec![field]), "{summary}");
    assert_eq!((back.step, back.objects.clone()), (PortalStep::Operate, vec![town]), "{summary}");
    assert!(into_town.outcome.starts_with("to room"), "{summary}");
    assert!(back.outcome.starts_with("to room") && back.outcome.contains(&format!("closed [{town}, {field}]")), "{summary}");
    // Compare the five-second hostility delay with elapsed frames at 40 ms each.
    assert!(into_town.frame >= 125);
    assert!(report.walks.len() >= points.len() + 2 && report.walks.iter().all(|walk| walk.3), "{summary}");
    // Free the entered portal before its partner.
    assert!(!report.objects.contains(&field) && !report.objects.contains(&town), "{summary}");

    // The two relocations land in town, then in the Blood Moor; nothing else jumps.
    assert_eq!(report.relocations.len(), 2, "{summary}");
    let at = |frame: u32| report.positions[frame as usize - 1][0];
    assert_eq!(planner.level(report.relocations[0].3), Some(TOWN_LEVEL));
    assert_eq!(planner.level(report.relocations[1].3), Some(MOOR_LEVEL));
    for &(frame, _, _, to) in &report.relocations {
        assert_eq!(at(frame), to, "relocation shows at frame {frame}");
    }
    for frame in 2..=report.positions.len() as u32 {
        let [a, b] = [at(frame - 1), at(frame)];
        if (a[0] - b[0]).abs() > 2 || (a[1] - b[1]).abs() > 2 {
            assert!(report.relocations.iter().any(|r| r.0 == frame), "walker jump {a:?} -> {b:?} at frame {frame}");
        }
    }

    // Check portal creation (0x51), ownership (0x82), cast and entry sounds and one 0x15 per move.
    // The field portal disappears with its room and the town portal through a queued removal
    // (0x0A).
    let messages = split(&stream);
    for portal in [field, town] {
        assert!(messages.iter().any(|m| matches!(m, ServerMessage::WorldObject(o) if o.unit_id == portal && o.object == TOWN_PORTAL)));
        assert!(messages.iter().any(|m| matches!(m, ServerMessage::PortalOwner(o) if o.portal_id == portal && o.owner_id == guid)));
        assert!(
            messages.iter().any(|m| matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == UNIT_OBJECT && u.unit_id == portal)),
            "0x0A of portal {portal}"
        );
    }
    // The creation update (0x0E) reaches the clients whose rooms hold the new portal: the walker
    // stands beside the field portal; the town portal's room is not among its rooms then, and a
    // room reveal sends the init packets only.
    let state = |portal: u32| {
        messages.iter().any(|m| matches!(m, ServerMessage::Cast(CastPacket::ObjectState { unit_id, .. }) if *unit_id == portal))
    };
    assert!(state(field) && !state(town));
    let pair_owner = messages
        .iter()
        .find_map(|m| match m {
            ServerMessage::PortalOwner(o) if o.portal_id == field => Some(o.target_portal_id),
            _ => None,
        })
        .unwrap();
    assert_eq!(pair_owner, town, "the field portal's 0x82 names its pair");
    let sounds: Vec<u16> = messages
        .iter()
        .filter_map(|m| match m {
            ServerMessage::PlaySound(s) if s.unit_type == 0 && s.unit_id == guid => Some(s.sound),
            _ => None,
        })
        .collect();
    assert_eq!(sounds.iter().filter(|&&s| s == 7).count(), 1, "cast sound {sounds:?}");
    assert_eq!(sounds.iter().filter(|&&s| s == 8).count(), 2, "enter sounds {sounds:?}");
    let reassigns: Vec<[i32; 2]> = messages
        .iter()
        .filter_map(|m| match m {
            ServerMessage::Reassign(r) if r.unit_type == 0 && r.unit_id == guid => Some([i32::from(r.x), i32::from(r.y)]),
            _ => None,
        })
        .collect();
    assert_eq!(reassigns, report.relocations.iter().map(|r| r.3).collect::<Vec<_>>(), "one 0x15 per relocation");
}
