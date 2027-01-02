//! What the fuzz targets need from inside the library. Only a build with `--cfg fuzzing`, as
//! cargo-fuzz makes it, has this.
use crate::{
    deadline::Deadline,
    transport::{Datagram, DatagramTransport},
};
use std::{collections::VecDeque, io};

pub mod embed;

pub use crate::hue::fuzz as hue;
pub use crate::lifx::fuzz as lifx;
pub use crate::wiz::fuzz as wiz;
pub use crate::yeelight::fuzz as yeelight;

/// What a step calls of a LIFX or WiZ light.
pub enum Call<const N: usize> {
    Send([u8; N]),
    Service { now: bool },
}

/// A light on a wire of memory: what it answers, and what it got.
#[derive(Default)]
pub struct Light {
    pub answers: VecDeque<Vec<u8>>,
    pub got: Vec<Vec<u8>>,
}
impl DatagramTransport for Light {
    fn send_batch(&mut self, packets: &[Datagram<'_>], _: &mut Deadline) -> io::Result<usize> {
        self.got.extend(packets.iter().map(|p| p.bytes.to_vec()));
        Ok(packets.len())
    }
    fn receive(&mut self, each: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        // A copy of exactly its length, so that a read past its end is found.
        for answer in self.answers.drain(..) {
            each(&answer.into_boxed_slice());
        }
        Ok(())
    }
    fn close(&mut self) {}
}
