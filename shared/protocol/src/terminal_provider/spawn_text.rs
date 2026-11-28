//! Adaptive encoding for private Spawn strings near the frame ceiling.

use std::fmt;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::de::{self, value::MapAccessDeserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::long_text::{parts, Chunks};
use super::{Text, LABEL};

const BASE64_BYTES: usize = LABEL / 4 * 3;

pub(super) struct SpawnText<'a, const MAX: usize>(pub &'a str);
pub(super) struct OwnedSpawnText<const MAX: usize>(pub String);

impl<const MAX: usize> Serialize for SpawnText<'_, MAX> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let value = self.0;
        if value.len() > MAX {
            return Err(serde::ser::Error::custom(
                "terminal provider text byte limit",
            ));
        }
        let raw_size = array_size(parts(value).map(escaped_len));
        // A full binary part is divisible by three, so only the last has padding.
        let base64_size = r#"{"base64":}"#.len()
            + array_size(
                value
                    .as_bytes()
                    .chunks(BASE64_BYTES)
                    .map(|part| part.len().div_ceil(3) * 4),
            );
        if base64_size < raw_size {
            Base64Object {
                base64: Base64Parts(value.as_bytes()),
            }
            .serialize(s)
        } else {
            s.collect_seq(parts(value))
        }
    }
}

fn array_size(bodies: impl Iterator<Item = usize>) -> usize {
    // Brackets, a quote pair per string and a comma between strings.
    let (count, body_bytes) =
        bodies.fold((0usize, 0), |(count, len), body| (count + 1, len + body));
    2 + body_bytes + 2 * count + count.saturating_sub(1)
}

fn escaped_len(value: &str) -> usize {
    // Match serde_json's compact string escaping. Non-ASCII is copied as UTF-8.
    value
        .bytes()
        .map(|byte| match byte {
            b'"' | b'\\' | b'\x08' | b'\t' | b'\n' | b'\x0c' | b'\r' => 2,
            0..=0x1f => 6,
            _ => 1,
        })
        .sum()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Base64Object<T> {
    base64: T,
}

struct Base64Parts<'a>(&'a [u8]);
struct Base64Part<'a>(&'a [u8]);

impl Serialize for Base64Parts<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.0.chunks(BASE64_BYTES).map(Base64Part))
    }
}

impl Serialize for Base64Part<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut buffer = [0; LABEL];
        let len = STANDARD
            .encode_slice(self.0, &mut buffer)
            .map_err(serde::ser::Error::custom)?;
        let token = std::str::from_utf8(&buffer[..len]).map_err(serde::ser::Error::custom)?;
        s.serialize_str(token)
    }
}

impl<'de, const MAX: usize> Deserialize<'de> for OwnedSpawnText<MAX> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(SpawnTextVisitor::<MAX>).map(Self)
    }
}

struct SpawnTextVisitor<const MAX: usize>;

impl<'de, const MAX: usize> Visitor<'de> for SpawnTextVisitor<MAX> {
    type Value = String;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("terminal provider text chunks or a base64 object")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<String, A::Error> {
        Chunks::<MAX>.visit_seq(seq)
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<String, A::Error> {
        let Base64Object { base64 } =
            Base64Object::<DecodedBase64<MAX>>::deserialize(MapAccessDeserializer::new(map))?;
        Ok(base64.0)
    }
}

struct DecodedBase64<const MAX: usize>(String);

impl<'de, const MAX: usize> Deserialize<'de> for DecodedBase64<MAX> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Parts<const MAX: usize>;

        impl<'de, const MAX: usize> Visitor<'de> for Parts<MAX> {
            type Value = String;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an array of bounded base64 parts")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<String, A::Error> {
                let mut decoded = Vec::new();
                let mut buffer = [0; BASE64_BYTES];
                while let Some(Text(part)) = seq.next_element::<Text<LABEL>>()? {
                    let len = STANDARD
                        .decode_slice(part, &mut buffer)
                        .map_err(de::Error::custom)?;
                    if len == 0 || len > MAX - decoded.len() {
                        return Err(de::Error::custom(
                            "terminal provider text byte limit or empty chunk",
                        ));
                    }
                    let required = decoded.len() + len;
                    if required > decoded.capacity() {
                        let target = required.max(decoded.capacity() * 2).min(MAX);
                        decoded.reserve_exact(target - decoded.len());
                    }
                    decoded.extend_from_slice(&buffer[..len]);
                }
                String::from_utf8(decoded.into_boxed_slice().into_vec())
                    .map_err(|_| de::Error::custom("terminal provider base64 text is not UTF-8"))
            }
        }

        d.deserialize_seq(Parts::<MAX>).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_provider_spawn_base64_rejects_invalid_parts_and_excess_decoded_bytes() {
        for (json, error) in [
            (r#"{"base64":["!"]}"#, "Invalid symbol"),
            (r#"{"base64":["/w=="]}"#, "not UTF-8"),
            (r#"{"base64":["YWI=","Yw=="]}"#, "text byte limit"),
            (r#"{"base64":[""]}"#, "empty chunk"),
        ] {
            let result = serde_json::from_str::<OwnedSpawnText<2>>(json);
            let message = result.err().unwrap().to_string();
            assert!(message.contains(error), "{message}");
        }
        let value =
            serde_json::from_str::<OwnedSpawnText<2>>(r#"{"base64":["ww==","qQ=="]}"#).unwrap();
        assert_eq!(value.0, "é");
    }

    #[test]
    fn terminal_provider_spawn_string_cost_matches_compact_json() {
        let text = (0..=127).map(char::from).collect::<String>() + "é𐐀";
        assert_eq!(
            escaped_len(&text) + 2,
            serde_json::to_vec(&text).unwrap().len()
        );
    }
}
