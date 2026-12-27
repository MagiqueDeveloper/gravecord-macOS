//! Reading many fields of one object. `value["name"]` hashes the name and searches the object's table each time, and
//! a channel or a role is read for a dozen names; [`fields!`] finds all of them in one walk over the object.

use serde_json::Value;

/// What a field that the object does not have reads as. The address tells it from a `null` that was sent.
pub(crate) static ABSENT: Value = Value::Null;

/// Whether the object has the field, `null` or not: `value.get(name).is_some()`.
pub(crate) fn sent(field: &Value) -> bool {
    !std::ptr::eq(field, &ABSENT)
}

/// `fields!(value => id: b"id", kind: b"type")` declares `id` and `kind` as `&Value`: what `value["id"]` and
/// `value["type"]` are, also when `value` is no object.
macro_rules! fields {
    ($value:expr => $($field:ident: $name:literal),+ $(,)?) => {
        $(let mut $field: &serde_json::Value = &$crate::fields::ABSENT;)+
        if let serde_json::Value::Object(object) = $value {
            for (name, value) in object {
                match name.as_bytes() {
                    $($name => $field = value,)+
                    _ => {}
                }
            }
        }
    };
}
pub(crate) use fields;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_walk_reads_what_the_index_reads() {
        let object = json!({"type": 4, "id": "7", "idx": 1, "name": null, "": 2, "ty": 3});
        for value in [&object, &json!([1]), &Value::Null, &json!("id")] {
            fields!(value => id: b"id", kind: b"type", name: b"name", gone: b"gone");
            assert_eq!(id, &value["id"]);
            assert_eq!(kind, &value["type"]);
            assert_eq!(name, &value["name"]);
            assert_eq!(gone, &value["gone"]);
            for (field, key) in [(id, "id"), (kind, "type"), (name, "name"), (gone, "gone")] {
                assert_eq!(sent(field), value.get(key).is_some());
            }
        }
    }
}
