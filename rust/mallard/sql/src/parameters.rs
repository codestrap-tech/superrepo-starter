use serde_json::Value;

pub fn count(serialized: &str) -> Result<usize, String> {
    fn walk(value: &Value, max: &mut usize) -> Result<(), String> {
        match value {
            Value::Array(items) => items.iter().try_for_each(|v| walk(v, max)),
            Value::Object(object) => {
                if object.get("class").and_then(|c| c.as_str()) == Some("PARAMETER") {
                    let id = object
                        .get("identifier")
                        .and_then(|i| i.as_str())
                        .unwrap_or("");
                    let n: usize = id.parse().map_err(|_| id.to_owned())?;
                    *max = (*max).max(n);
                }
                object.values().try_for_each(|v| walk(v, max))
            }
            _ => Ok(()),
        }
    }
    let tree: Value = serde_json::from_str(serialized).unwrap_or_default();
    let mut max = 0;
    walk(&tree, &mut max)?;
    Ok(max)
}
