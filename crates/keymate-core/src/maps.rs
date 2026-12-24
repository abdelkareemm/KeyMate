//! Insertion-ordered string-keyed maps matching C# `Dictionary<string, T>` behaviour (and JSON order).
use crate::json::eq_ignore_case;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::marker::PhantomData;

/// A small insertion-ordered map with either ordinal or case-insensitive (`OrdinalIgnoreCase`) keys.
///
/// `KeyMateConfig::assignments` is case-insensitive (device ids differ in case between Windows APIs);
/// profile shortcuts and compatibility overrides are ordinal, exactly as in the C# model.
#[derive(Clone, PartialEq)]
pub struct StrMap<V> {
    entries: Vec<(String, V)>,
    ignore_case: bool,
}

impl<V> Default for StrMap<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V: fmt::Debug> fmt::Debug for StrMap<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.entries.iter().map(|(k, v)| (k, v)))
            .finish()
    }
}

impl<V> StrMap<V> {
    /// An empty ordinal (case-sensitive) map.
    pub const fn new() -> Self {
        StrMap {
            entries: Vec::new(),
            ignore_case: false,
        }
    }
    /// An empty case-insensitive map.
    pub const fn new_ignore_case() -> Self {
        StrMap {
            entries: Vec::new(),
            ignore_case: true,
        }
    }
    pub fn is_ignore_case(&self) -> bool {
        self.ignore_case
    }
    fn matches(&self, a: &str, b: &str) -> bool {
        if self.ignore_case {
            eq_ignore_case(a, b)
        } else {
            a == b
        }
    }
    fn position(&self, key: &str) -> Option<usize> {
        self.entries.iter().position(|(k, _)| self.matches(k, key))
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn get(&self, key: &str) -> Option<&V> {
        self.position(key).map(|i| &self.entries[i].1)
    }
    pub fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.position(key).map(move |i| &mut self.entries[i].1)
    }
    pub fn contains_key(&self, key: &str) -> bool {
        self.position(key).is_some()
    }
    /// The stored spelling of `key`.
    pub fn stored_key(&self, key: &str) -> Option<&str> {
        self.position(key).map(|i| self.entries[i].0.as_str())
    }
    /// Inserts or replaces (`dict[key] = value`; an existing entry keeps its position and original key spelling).
    pub fn insert(&mut self, key: impl Into<String>, value: V) -> Option<V> {
        let key = key.into();
        match self.position(&key) {
            Some(i) => Some(std::mem::replace(&mut self.entries[i].1, value)),
            None => {
                self.entries.push((key, value));
                None
            }
        }
    }
    /// Adds only when absent (`TryAdd`). Returns false when the key already exists.
    pub fn try_insert(&mut self, key: impl Into<String>, value: V) -> bool {
        let key = key.into();
        if self.contains_key(&key) {
            return false;
        }
        self.entries.push((key, value));
        true
    }
    pub fn remove(&mut self, key: &str) -> Option<V> {
        self.position(key).map(|i| self.entries.remove(i).1)
    }
    pub fn retain(&mut self, mut keep: impl FnMut(&str, &V) -> bool) {
        self.entries.retain(|(k, v)| keep(k, v));
    }
    pub fn clear(&mut self) {
        self.entries.clear();
    }
    pub fn iter(&self) -> impl Iterator<Item = (&str, &V)> + '_ {
        self.entries.iter().map(|(k, v)| (k.as_str(), v))
    }
    pub fn keys(&self) -> impl Iterator<Item = &str> + '_ {
        self.entries.iter().map(|(k, _)| k.as_str())
    }
    pub fn values(&self) -> impl Iterator<Item = &V> + '_ {
        self.entries.iter().map(|(_, v)| v)
    }
    /// Converts to a case-insensitive map. Fails (returns the clashing key) if two keys differ only by case,
    /// like `new Dictionary(source, StringComparer.OrdinalIgnoreCase)`.
    pub fn into_ignore_case(self) -> Result<Self, String> {
        let mut out = StrMap::new_ignore_case();
        for (k, v) in self.entries {
            if out.contains_key(&k) {
                return Err(k);
            }
            out.entries.push((k, v));
        }
        Ok(out)
    }
}

impl<V: Clone> StrMap<V> {
    pub fn from_pairs<K: Into<String>>(
        ignore_case: bool,
        pairs: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        let mut m = if ignore_case {
            StrMap::new_ignore_case()
        } else {
            StrMap::new()
        };
        for (k, v) in pairs {
            m.insert(k, v);
        }
        m
    }
}

impl<V: Serialize> Serialize for StrMap<V> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(self.entries.len()))?;
        for (k, v) in &self.entries {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

impl<'de, V: Deserialize<'de>> Deserialize<'de> for StrMap<V> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct MapVisitor<V>(PhantomData<V>);
        impl<'de, V: Deserialize<'de>> Visitor<'de> for MapVisitor<V> {
            type Value = StrMap<V>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<StrMap<V>, A::Error> {
                let mut m = StrMap::new();
                while let Some((k, v)) = access.next_entry::<String, V>()? {
                    // Last duplicate wins, like Dictionary deserialization in System.Text.Json.
                    match m.position(&k) {
                        Some(i) => m.entries[i].1 = v,
                        None => m.entries.push((k, v)),
                    }
                }
                Ok(m)
            }
        }
        d.deserialize_map(MapVisitor(PhantomData))
    }
}

impl<'a, V> IntoIterator for &'a StrMap<V> {
    type Item = (&'a str, &'a V);
    type IntoIter =
        std::iter::Map<std::slice::Iter<'a, (String, V)>, fn(&'a (String, V)) -> (&'a str, &'a V)>;
    fn into_iter(self) -> Self::IntoIter {
        fn pair<V>(e: &(String, V)) -> (&str, &V) {
            (e.0.as_str(), &e.1)
        }
        self.entries
            .iter()
            .map(pair as fn(&'a (String, V)) -> (&'a str, &'a V))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_insensitive_lookup_keeps_spelling_and_order() {
        let mut m = StrMap::new_ignore_case();
        m.insert("ABC", 1);
        m.insert("def", 2);
        assert_eq!(m.get("abc"), Some(&1));
        m.insert("abc", 3);
        assert_eq!(m.stored_key("ABC"), Some("ABC"));
        assert_eq!(m.keys().collect::<Vec<_>>(), ["ABC", "def"]);
        assert_eq!(m.remove("DEF"), Some(2));
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn case_clash_is_detected() {
        let m = StrMap::from_pairs(false, [("a", 1), ("A", 2)]);
        assert_eq!(m.len(), 2);
        assert_eq!(m.into_ignore_case().unwrap_err(), "A");
    }
}
