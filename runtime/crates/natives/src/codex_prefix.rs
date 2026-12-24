//! Debug-only wire comparison for full Codex requests. Fingerprints never
//! authorize a continuation; only exact item comparisons can do that.

use std::fmt;

use napi::{JsString, Result};
use napi_derive::napi;
use serde::de::{Deserializer, SeqAccess, Visitor};
use serde_json::value::RawValue;
use xxhash_rust::xxh64::xxh64;

use crate::js;

const MAX_ITEMS: usize = 16_384;

#[derive(Default)]
#[napi]
pub struct CodexInputHistory {
	hashes: Vec<u64>,
}

#[napi]
impl CodexInputHistory {
	#[napi(constructor)]
	pub fn new() -> Self {
		Self::default()
	}

	/// Compare JSON.stringify(input) with the previous full request in wire
	/// order. A negative result means the observation was not comparable.
	#[napi]
	pub fn observe(&mut self, input: JsString<'_>) -> Result<i32> {
		let json = js::utf8(input)?;
		let mut reader = serde_json::Deserializer::from_str(&json);
		match reader.deserialize_seq(&mut *self) {
			Ok(matched) => Ok(matched),
			Err(_) => {
				self.hashes.clear();
				Ok(-1)
			},
		}
	}
}

impl<'de> Visitor<'de> for &mut CodexInputHistory {
	type Value = i32;

	fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		formatter.write_str("a Codex input array")
	}

	fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> std::result::Result<i32, A::Error> {
		let mut matched = 0;
		let mut index = 0;
		while let Some(item) = items.next_element::<&RawValue>()? {
			if index == MAX_ITEMS {
				return Err(serde::de::Error::custom("Codex input limit"));
			}
			let hash = xxh64(item.get().as_bytes(), 0);
			if let Some(previous) = self.hashes.get_mut(index) {
				if matched == index && *previous == hash {
					matched += 1;
				}
				*previous = hash;
			} else {
				self.hashes.push(hash);
			}
			index += 1;
		}
		self.hashes.truncate(index);
		Ok(matched as i32)
	}
}
