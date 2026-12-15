//! Native negotiation runs on the pending admission worker under the logon's deadline.

use std::{
    io::{self, Read, Write},
    net::TcpStream,
    thread,
    time::Instant,
};

use d2_gs::d2r::{Profile, negotiate_server_with_mods};

use crate::{host::StopHandle, session::SOCKET_POLL};

pub(super) fn negotiate(
    socket: &TcpStream,
    profile: Profile,
    stop: &StopHandle,
    deadline: Instant,
) -> io::Result<()> {
    // Blocking receive timeouts can invalidate a Windows socket. Admission switches back
    // to blocking mode before greeting. No buffered reader may consume the pipelined logon.
    socket.set_nonblocking(true)?;
    let mut stream = AdmissionSocket {
        socket,
        stop,
        deadline,
    };
    let manifest = crate::mods::active_mod_manifest();
    negotiate_server_with_mods(&mut stream, profile, &manifest).map(|_| ())
}

struct AdmissionSocket<'a> {
    socket: &'a TcpStream,
    stop: &'a StopHandle,
    deadline: Instant,
}

impl AdmissionSocket<'_> {
    fn poll(
        &mut self,
        mut transfer: impl FnMut(&mut &TcpStream) -> io::Result<usize>,
    ) -> io::Result<usize> {
        loop {
            if self.stop.is_requested() {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match transfer(&mut self.socket) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(SOCKET_POLL.min(remaining));
                }
                result => return result,
            }
        }
    }
}

impl Read for AdmissionSocket<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.poll(|socket| socket.read(buf))
    }
}

impl Write for AdmissionSocket<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.poll(|socket| socket.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}
