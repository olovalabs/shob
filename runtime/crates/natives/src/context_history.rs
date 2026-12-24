//! Session-local history checkpoints. IDs are opaque, never hashes of prompt
//! text. The host owns the messages; the index retains no payloads.

use napi::{Error, Result, Status};
use napi_derive::napi;

const MAX_MESSAGES: usize = 16_384;

#[derive(Default)]
#[napi]
pub struct ContextHistory {
	ids:         Vec<u32>,
	checkpoints: Vec<f64>,
}

#[napi]
impl ContextHistory {
	#[napi(constructor)]
	pub fn new() -> Self {
		Self::default()
	}

	/// A changed successor can change the preceding assistant's replay.
	/// Zero marks a mutable message and is never a reusable identity.
	#[napi]
	pub fn prefix(&self, ids: &[u32], length: u32, lookahead: bool) -> u32 {
		let length = ids.len().min(length as usize);
		let matched = self
			.ids
			.iter()
			.zip(&ids[..length])
			.take_while(|(old, new)| **new != 0 && old == new)
			.count();
		let changed = matched != length || matched != self.ids.len();
		matched.saturating_sub(usize::from(lookahead && changed)) as u32
	}

	#[napi]
	pub fn checkpoint(&self, prefix: u32) -> Result<f64> {
		if prefix == 0 {
			return Ok(0.0);
		}
		self
			.checkpoints
			.get(prefix as usize - 1)
			.copied()
			.ok_or_else(|| Error::new(Status::InvalidArg, "unknown history prefix"))
	}

	/// Publish only after the complete suffix was projected successfully.
	#[napi]
	pub fn commit(&mut self, ids: &[u32], values: &[f64], prefix: u32, length: u32) -> Result<()> {
		let start = prefix as usize;
		let end = length as usize;
		if start > self.ids.len()
			|| start > end
			|| end > MAX_MESSAGES
			|| end > ids.len()
			|| end > values.len()
		{
			return Err(Error::new(Status::InvalidArg, "invalid history range"));
		}
		self.ids.truncate(start);
		self.checkpoints.truncate(start);
		self.ids.extend_from_slice(&ids[start..end]);
		self.checkpoints.extend_from_slice(&values[start..end]);
		Ok(())
	}
}
