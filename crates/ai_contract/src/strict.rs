use serde_json::Value as V;

/// 入れ子を含む重複キーを、マップへ変換する前に拒否する。
pub fn strict_json(raw: &[u8]) -> serde_json::Result<V> {
    use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
    struct Unique(V);
    struct Check;
    impl<'de> Deserialize<'de> for Unique {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_any(Check)
        }
    }
    impl<'de> Visitor<'de> for Check {
        type Value = Unique;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("JSON")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Unique, M::Error> {
            let mut object = serde_json::Map::new();
            while let Some(key) = map.next_key::<String>()? {
                if object.contains_key(&key) {
                    return Err(M::Error::custom("duplicate key"));
                }
                object.insert(key, map.next_value::<Unique>()?.0);
            }
            Ok(Unique(V::Object(object)))
        }
        fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Unique, S::Error> {
            let mut rows = vec![];
            while let Some(v) = seq.next_element::<Unique>()? {
                rows.push(v.0)
            }
            Ok(Unique(V::Array(rows)))
        }
        fn visit_str<E>(self, v: &str) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_u64<E>(self, v: u64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_f64<E>(self, v: f64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_bool<E>(self, v: bool) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_unit<E>(self) -> Result<Unique, E> {
            Ok(Unique(V::Null))
        }
    }
    Ok(serde_json::from_slice::<Unique>(raw)?.0)
}
