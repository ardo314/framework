use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn snake(name: &str) -> String {
    let name = name.replace('-', "_");
    match name.as_str() {
        "self" | "super" | "crate" => format!("{name}_"),
        "as" | "async" | "await" | "break" | "const" | "continue" | "dyn" | "else" | "enum"
        | "extern" | "false" | "fn" | "for" | "if" | "impl" | "in" | "let" | "loop" | "match"
        | "mod" | "move" | "mut" | "pub" | "ref" | "return" | "static" | "struct" | "trait"
        | "true" | "type" | "unsafe" | "use" | "where" | "while" | "abstract" | "become"
        | "box" | "do" | "final" | "gen" | "macro" | "override" | "priv" | "try" | "typeof"
        | "unsized" | "virtual" | "yield" => format!("r#{name}"),
        _ => name,
    }
}

pub(crate) fn camel(name: &str) -> String {
    let mut result = String::new();
    for word in name.split('-') {
        let mut chars = word.chars();
        result.push(
            chars
                .next()
                .expect("validated identifier segment")
                .to_ascii_uppercase(),
        );
        result.push_str(chars.as_str());
    }
    result
}

// Reserve all natural names first, so generated suffixes cannot steal another
// schema item's ordinary name. Sorting makes collision resolution input-independent.
pub(crate) fn allocate(
    entries: impl IntoIterator<Item = (String, String)>,
    reserved: &[&str],
    camel: bool,
) -> BTreeMap<String, String> {
    let entries: BTreeMap<_, _> = entries.into_iter().collect();
    let natural: BTreeSet<_> = entries.values().cloned().collect();
    let mut used: BTreeSet<String> = reserved.iter().map(|name| (*name).into()).collect();
    let mut names = BTreeMap::new();
    for (key, name) in entries {
        let resolved = if used.insert(name.clone()) {
            name.clone()
        } else {
            let mut index = 2;
            loop {
                let candidate = if camel {
                    format!("{name}{index}")
                } else {
                    format!("{name}_{index}")
                };
                if !natural.contains(&candidate) && used.insert(candidate.clone()) {
                    break candidate;
                }
                index += 1;
            }
        };
        names.insert(key, resolved);
    }
    names
}
