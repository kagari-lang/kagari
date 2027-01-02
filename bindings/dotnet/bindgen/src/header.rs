use regex::{Captures, Regex};
use std::collections::HashMap;

pub fn constants(header: &str) -> String {
    let mut result = String::new();
    for line in header.lines() {
        if let Some((name, value)) = line
            .strip_prefix("#define KAGARI_")
            .and_then(|s| s.split_once(' '))
        {
            result.push_str(&format!(
                "public const uint KAGARI_{name} = {value};\n        "
            ));
        }
    }
    result
}

// Independent of csbindgen: expand the C typedefs, including callbacks, and
// compare every parameter in order, preserving pointer depth and C bool width.
pub fn verify(header: &str, generated: &str) -> usize {
    let mut types = HashMap::from([
        ("uint32_t", "uint".to_string()),
        ("bool", "byte".to_string()),
        ("size_t", "nuint".to_string()),
    ]);
    for capture in Regex::new(r"typedef uint32_t (\w+);")
        .unwrap()
        .captures_iter(header)
    {
        types.insert(capture.get(1).unwrap().as_str(), "uint".to_string());
    }
    let word = Regex::new(r"\b\w+\b").unwrap();
    let convert = |s: &str, types: &HashMap<&str, String>| {
        let c = s.replace("const ", "").replace("struct ", "");
        word.replace_all(&c, |m: &Captures<'_>| {
            types.get(&m[0]).cloned().unwrap_or_else(|| m[0].to_owned())
        })
        .split_whitespace()
        .collect::<String>()
    };
    let callbacks = Regex::new(r"typedef (\w+) \(\*(\w+)\)\(([^;]*)\);").unwrap();
    for c in callbacks.captures_iter(header) {
        let args = convert(&c[3], &types);
        let result = convert(&c[1], &types);
        types.insert(
            c.get(2).unwrap().as_str(),
            format!("delegate*unmanaged[Cdecl]<{args},{result}>"),
        );
    }
    let cs: String = generated.replace('@', "").split_whitespace().collect();
    let functions = Regex::new(r"(?m)^([\w *]+)(kagari_\w+)\(([^;]*)\);").unwrap();
    let mut count = 0;
    for c in functions.captures_iter(header) {
        let name = &c[2];
        let result = convert(&c[1], &types);
        let args = if &c[3] == "void" {
            String::new()
        } else {
            convert(&c[3], &types)
        };
        let expected = format!("publicstaticextern{result}{name}({args});");
        assert!(cs.contains(&expected), "signature mismatch: {expected}");
        count += 1;
    }
    assert!(count > 0);
    assert_eq!(count, generated.matches("public static extern ").count());
    count
}
