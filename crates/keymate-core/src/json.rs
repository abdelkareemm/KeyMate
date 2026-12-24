//! JSON compatible with .NET `System.Text.Json`.
//!
//! * [`to_net_pretty`] reproduces `WriteIndented = true` output byte for byte (2-space indent, CRLF line breaks,
//!   `"Key": value`, `[]`/`{}` for empty containers, no trailing newline).
//! * [`to_net_compact`] reproduces the compact output used by the SDK protocol.
//! * Strings are escaped like `JavaScriptEncoder.Default`: everything outside printable ASCII plus
//!   `" & ' + < > \`` is written as an uppercase `\uXXXX` escape (`\b \t \n \f \r \\` keep their short forms).
//! * Doubles use the .NET shortest round-trip format (`1`, `0.1`, `1E-05`, `1.5E+17`).
//! * [`parse_strict`] rejects duplicate property names (as `JsonNode.Parse` does) and nesting deeper than a limit.
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::Serialize;
use serde_json::{Map, Value};
use std::fmt;
use std::io;

/// Serializes like `JsonSerializer.Serialize(value, new JsonSerializerOptions { WriteIndented = true })`.
pub fn to_net_pretty<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    let mut out = Vec::with_capacity(1024);
    let mut ser = serde_json::Serializer::with_formatter(&mut out, NetFormatter::pretty());
    value.serialize(&mut ser)?;
    // The formatter only ever writes ASCII.
    Ok(String::from_utf8(out).unwrap_or_default())
}

/// Serializes like `JsonSerializer.SerializeToUtf8Bytes(value)` with `WriteIndented = false`.
pub fn to_net_compact<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(128);
    write_net_compact(&mut out, value)?;
    Ok(out)
}

/// Appends the compact .NET-style serialization of `value` to `out`.
pub fn write_net_compact<T: Serialize + ?Sized>(
    out: &mut Vec<u8>,
    value: &T,
) -> serde_json::Result<()> {
    let mut ser = serde_json::Serializer::with_formatter(out, NetFormatter::compact());
    value.serialize(&mut ser)
}

/// A `serde_json` formatter that mimics `System.Text.Json`'s `Utf8JsonWriter` with the default encoder.
#[derive(Debug, Clone)]
pub struct NetFormatter {
    pretty: bool,
    indent: usize,
    has_value: bool,
}

impl NetFormatter {
    pub fn pretty() -> Self {
        NetFormatter {
            pretty: true,
            indent: 0,
            has_value: false,
        }
    }
    pub fn compact() -> Self {
        NetFormatter {
            pretty: false,
            indent: 0,
            has_value: false,
        }
    }
    fn newline<W: ?Sized + io::Write>(&self, w: &mut W) -> io::Result<()> {
        w.write_all(b"\r\n")?;
        for _ in 0..self.indent {
            w.write_all(b"  ")?;
        }
        Ok(())
    }
}

/// True when `JavaScriptEncoder.Default` would escape this character.
#[inline]
fn needs_escape(c: char) -> bool {
    !matches!(c, ' '..='~') || matches!(c, '"' | '&' | '\'' | '+' | '<' | '>' | '`' | '\\')
}

fn write_escaped_char<W: ?Sized + io::Write>(w: &mut W, c: char) -> io::Result<()> {
    match c {
        '\\' => w.write_all(b"\\\\"),
        '\u{8}' => w.write_all(b"\\b"),
        '\t' => w.write_all(b"\\t"),
        '\n' => w.write_all(b"\\n"),
        '\u{c}' => w.write_all(b"\\f"),
        '\r' => w.write_all(b"\\r"),
        _ => {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                write!(w, "\\u{:04X}", unit)?;
            }
            Ok(())
        }
    }
}

impl serde_json::ser::Formatter for NetFormatter {
    fn write_f64<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        writer.write_all(format_net_double(value).as_bytes())
    }
    fn write_f32<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f32) -> io::Result<()> {
        writer.write_all(format_net_double(f64::from(value)).as_bytes())
    }

    fn write_string_fragment<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        let mut start = 0;
        for (i, c) in fragment.char_indices() {
            if needs_escape(c) {
                writer.write_all(&fragment.as_bytes()[start..i])?;
                write_escaped_char(writer, c)?;
                start = i + c.len_utf8();
            }
        }
        writer.write_all(&fragment.as_bytes()[start..])
    }

    fn write_char_escape<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        char_escape: serde_json::ser::CharEscape,
    ) -> io::Result<()> {
        use serde_json::ser::CharEscape;
        let c = match char_escape {
            CharEscape::Quote => '"',
            CharEscape::ReverseSolidus => '\\',
            CharEscape::Solidus => '/',
            CharEscape::Backspace => '\u{8}',
            CharEscape::FormFeed => '\u{c}',
            CharEscape::LineFeed => '\n',
            CharEscape::CarriageReturn => '\r',
            CharEscape::Tab => '\t',
            CharEscape::AsciiControl(b) => char::from(b),
        };
        if c == '/' {
            return writer.write_all(b"/");
        }
        write_escaped_char(writer, c)
    }

    fn begin_array<W: ?Sized + io::Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.indent += 1;
        self.has_value = false;
        writer.write_all(b"[")
    }
    fn end_array<W: ?Sized + io::Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.indent -= 1;
        if self.pretty && self.has_value {
            self.newline(writer)?;
        }
        self.has_value = true;
        writer.write_all(b"]")
    }
    fn begin_array_value<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if !first {
            writer.write_all(b",")?;
        }
        if self.pretty {
            self.newline(writer)?;
        }
        Ok(())
    }
    fn end_array_value<W: ?Sized + io::Write>(&mut self, _writer: &mut W) -> io::Result<()> {
        self.has_value = true;
        Ok(())
    }
    fn begin_object<W: ?Sized + io::Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.indent += 1;
        self.has_value = false;
        writer.write_all(b"{")
    }
    fn end_object<W: ?Sized + io::Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.indent -= 1;
        if self.pretty && self.has_value {
            self.newline(writer)?;
        }
        self.has_value = true;
        writer.write_all(b"}")
    }
    fn begin_object_key<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if !first {
            writer.write_all(b",")?;
        }
        if self.pretty {
            self.newline(writer)?;
        }
        Ok(())
    }
    fn begin_object_value<W: ?Sized + io::Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(if self.pretty { b": " } else { b":" })
    }
    fn end_object_value<W: ?Sized + io::Write>(&mut self, _writer: &mut W) -> io::Result<()> {
        self.has_value = true;
        Ok(())
    }
}

/// Formats a double the way .NET Core 3.0+ does for round-trip output (`double.ToString("R")`).
/// Non-finite values (never produced by validated data) are written as `0`, since JSON has no representation.
pub fn format_net_double(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    // Rust's `{:e}` gives the shortest round-trip digits: "-1.2345e-7".
    let sci = format!("{:e}", value);
    let (mantissa, exponent) = match sci.split_once('e') {
        Some(parts) => parts,
        None => return sci,
    };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut out = String::with_capacity(digits.len() + 8);
    if negative {
        out.push('-');
    }
    if !(-4..17).contains(&exponent) {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('E');
        out.push(if exponent < 0 { '-' } else { '+' });
        out.push_str(&format!("{:02}", exponent.unsigned_abs()));
    } else if exponent < 0 {
        out.push_str("0.");
        for _ in 0..(-exponent - 1) {
            out.push('0');
        }
        out.push_str(&digits);
    } else {
        let int_len = exponent as usize + 1;
        if digits.len() <= int_len {
            out.push_str(&digits);
            for _ in digits.len()..int_len {
                out.push('0');
            }
        } else {
            out.push_str(&digits[..int_len]);
            out.push('.');
            out.push_str(&digits[int_len..]);
        }
    }
    out
}

/// Parses JSON like `JsonNode.Parse`: duplicate property names in one object are an error, and nesting deeper
/// than `max_depth` is rejected.
pub fn parse_strict(text: &[u8], max_depth: usize) -> serde_json::Result<Value> {
    let mut de = serde_json::Deserializer::from_slice(text);
    let value = StrictValue::deserialize_value(&mut de)?;
    de.end()?;
    if depth(&value) > max_depth {
        return Err(de::Error::custom(format!(
            "The maximum configured depth of {max_depth} has been exceeded."
        )));
    }
    Ok(value)
}

fn depth(v: &Value) -> usize {
    match v {
        Value::Array(a) => 1 + a.iter().map(depth).max().unwrap_or(0),
        Value::Object(o) => 1 + o.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

struct StrictValue;

impl StrictValue {
    fn deserialize_value<'de, D: Deserializer<'de>>(d: D) -> Result<Value, D::Error> {
        d.deserialize_any(StrictVisitor)
    }
}

struct StrictSeed;
impl<'de> de::DeserializeSeed<'de> for StrictSeed {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(StrictVisitor)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }
    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::from(v))
    }
    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(serde_json::Number::from_f64(v)
            .map(Value::Number)
            .unwrap_or(Value::Null))
    }
    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }
    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(StrictVisitor)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(v) = seq.next_element_seed(StrictSeed)? {
            items.push(v);
        }
        Ok(Value::Array(items))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut out = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if out.contains_key(&key) {
                return Err(de::Error::custom(format!(
                    "duplicate property name \"{key}\""
                )));
            }
            let value = map.next_value_seed(StrictSeed)?;
            out.insert(key, value);
        }
        Ok(Value::Object(out))
    }
}

/// Describes which object property names should be matched case-insensitively (as with
/// `PropertyNameCaseInsensitive = true`). Dictionary-valued properties are `Leaf` so their keys are preserved.
#[derive(Debug, Clone, Copy)]
pub enum Shape {
    Leaf,
    Object(&'static [(&'static str, Shape)]),
    Array(&'static Shape),
}

/// Renames object properties that match a schema field ignoring ASCII case to the canonical spelling.
/// Unknown properties are kept (and ignored by the typed deserializer, like System.Text.Json does).
pub fn canonicalize(value: &mut Value, shape: Shape) {
    match (shape, value) {
        (Shape::Array(item), Value::Array(items)) => {
            for v in items {
                canonicalize(v, *item);
            }
        }
        (Shape::Object(fields), Value::Object(map)) => {
            let old = std::mem::take(map);
            let mut renamed: Vec<(String, Value)> = Vec::with_capacity(old.len());
            for (key, mut v) in old {
                match fields
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(&key))
                {
                    Some((name, child)) => {
                        canonicalize(&mut v, *child);
                        // An exact-case spelling wins over a differently-cased duplicate.
                        if key == *name || !renamed.iter().any(|(k, _)| k == name) {
                            renamed.retain(|(k, _)| k != name);
                            renamed.push(((*name).to_string(), v));
                        }
                    }
                    None => renamed.push((key, v)),
                }
            }
            map.extend(renamed);
        }
        _ => {}
    }
}

/// Case-insensitive equality matching .NET `StringComparison.OrdinalIgnoreCase` for practical inputs
/// (simple one-to-one upper-case mapping per character).
pub fn eq_ignore_case(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(b);
    }
    let mut x = a.chars().map(upper);
    let mut y = b.chars().map(upper);
    loop {
        match (x.next(), y.next()) {
            (None, None) => return true,
            (Some(p), Some(q)) if p == q => {}
            _ => return false,
        }
    }
}

/// Upper-cases one character with a one-to-one mapping (characters with multi-character upper forms are kept).
pub fn upper(c: char) -> char {
    let mut it = c.to_uppercase();
    match (it.next(), it.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

/// Upper-cases a string per character (`ToUpperInvariant` for practical inputs).
pub fn to_upper_invariant(s: &str) -> String {
    s.chars().map(upper).collect()
}

/// Declares a string-serialized enum compatible with `JsonStringEnumConverter`: written as the variant name,
/// read case-insensitively from the name, a numeric string or an integer.
#[macro_export]
#[doc(hidden)]
macro_rules! net_enum {
    ($(#[$meta:meta])* pub enum $name:ident { $($(#[$vmeta:meta])* $variant:ident = $value:expr),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($(#[$vmeta])* $variant = $value),+ }

        impl $name {
            /// Every variant in declaration order.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            /// The C# enum member name.
            pub const fn as_str(self) -> &'static str {
                match self { $($name::$variant => stringify!($variant)),+ }
            }
            /// The underlying C# integer value.
            pub const fn value(self) -> i64 { self as i64 }
            /// Parses a member name ignoring case (like `Enum.TryParse(..., ignoreCase: true)`).
            pub fn parse(text: &str) -> Option<Self> {
                let t = text.trim();
                $(if t.eq_ignore_ascii_case(stringify!($variant)) { return Some($name::$variant); })+
                t.parse::<i64>().ok().and_then(Self::from_value)
            }
            /// Maps an integer to a defined member.
            pub fn from_value(v: i64) -> Option<Self> {
                $(if v == $value { return Some($name::$variant); })+
                None
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result { f.write_str(self.as_str()) }
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, s: S) -> ::std::result::Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(d: D) -> ::std::result::Result<Self, D::Error> {
                struct V;
                impl<'de> ::serde::de::Visitor<'de> for V {
                    type Value = $name;
                    fn expecting(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                        f.write_str(concat!("a ", stringify!($name), " name or value"))
                    }
                    fn visit_str<E: ::serde::de::Error>(self, v: &str) -> ::std::result::Result<$name, E> {
                        $name::parse(v).ok_or_else(|| E::custom(concat!("unknown ", stringify!($name))))
                    }
                    fn visit_i64<E: ::serde::de::Error>(self, v: i64) -> ::std::result::Result<$name, E> {
                        $name::from_value(v).ok_or_else(|| E::custom(concat!("undefined ", stringify!($name))))
                    }
                    fn visit_u64<E: ::serde::de::Error>(self, v: u64) -> ::std::result::Result<$name, E> {
                        i64::try_from(v).ok().and_then($name::from_value).ok_or_else(|| E::custom(concat!("undefined ", stringify!($name))))
                    }
                }
                d.deserialize_any(V)
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_match_dotnet() {
        let cases: &[(f64, &str)] = &[
            (1e14, "100000000000000"),
            (1e15, "1000000000000000"),
            (1e16, "10000000000000000"),
            (1e17, "1E+17"),
            (1.5e16, "15000000000000000"),
            (1.5e17, "1.5E+17"),
            (1.2345e20, "1.2345E+20"),
            (1e21, "1E+21"),
            (1e-4, "0.0001"),
            (1e-5, "1E-05"),
            (1.5e-5, "1.5E-05"),
            (1e-6, "1E-06"),
            (1.5e-6, "1.5E-06"),
            (0.1, "0.1"),
            (-0.0, "-0"),
            (123456789012345678.0, "1.2345678901234568E+17"),
            (f64::MAX, "1.7976931348623157E+308"),
            (5e-324, "5E-324"),
            (0.30000000000000004, "0.30000000000000004"),
            (1e22, "1E+22"),
            (12345678901234567890.0, "1.2345678901234567E+19"),
            (123456789.125, "123456789.125"),
            (-1920.0, "-1920"),
            (32.5, "32.5"),
        ];
        for (v, expected) in cases {
            assert_eq!(format_net_double(*v), *expected, "{v}");
        }
    }

    #[test]
    fn strings_match_default_encoder() {
        let s = "\u{1}\u{7}\u{8}\t\n\u{c}\r\u{7f}\u{80}\u{a0}\u{2028} ~";
        let out = String::from_utf8(to_net_compact(s).unwrap()).unwrap();
        assert_eq!(out, r#""\u0001\u0007\b\t\n\f\r\u007F\u0080\u00A0\u2028 ~""#);
        let out = String::from_utf8(to_net_compact("Zoë <&> \"q\" 'a' + `b` \\ / é 😀").unwrap())
            .unwrap();
        assert_eq!(
            out,
            r#""Zo\u00EB \u003C\u0026\u003E \u0022q\u0022 \u0027a\u0027 \u002B \u0060b\u0060 \\ / \u00E9 \uD83D\uDE00""#
        );
    }

    #[test]
    fn strict_parse_rejects_duplicates_and_depth() {
        assert!(parse_strict(br#"{"a":1,"a":2}"#, 32).is_err());
        assert!(parse_strict(br#"{"a":{"b":1},"b":{"b":2}}"#, 32).is_ok());
        let deep = "[".repeat(40) + &"]".repeat(40);
        assert!(parse_strict(deep.as_bytes(), 32).is_err());
        assert!(parse_strict(b"{} x", 32).is_err());
    }

    #[test]
    fn pretty_layout() {
        let v = serde_json::json!({"A": [], "B": {}, "C": [1, {"D": null}]});
        assert_eq!(
            to_net_pretty(&v).unwrap(),
            "{\r\n  \"A\": [],\r\n  \"B\": {},\r\n  \"C\": [\r\n    1,\r\n    {\r\n      \"D\": null\r\n    }\r\n  ]\r\n}"
        );
    }
}
