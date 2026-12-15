//! A `PF_ROUTE` socket: the kernel copies every routing, interface and
//! address message to it.

use std::fs::File;
use std::io::{self, Read};

use async_io::Async;

use crate::desktop::link::route_socket;

pub(super) struct Monitor {
    socket: Async<File>,
    buf: Vec<u8>,
}

impl Monitor {
    pub(super) fn new() -> io::Result<Self> {
        Ok(Self {
            socket: Async::new(File::from(route_socket()?))?,
            buf: vec![0; 4096],
        })
    }

    pub(super) async fn changed(&mut self) -> io::Result<()> {
        let buf = &mut self.buf;
        self.socket.read_with(|mut file| file.read(buf)).await?;
        // Drain the rest of the burst without waiting.
        loop {
            match self.socket.get_ref().read(&mut self.buf) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) => return Err(error),
            }
        }
    }
}
