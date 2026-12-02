use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::*;

pub(crate) fn validate(schema: &mut Schema) -> Result<(), Diagnostic> {
    validate_all(std::slice::from_mut(schema))
}

pub(crate) fn validate_all(schemas: &mut [Schema]) -> Result<(), Diagnostic> {
    let mut declarations = BTreeMap::new();
    let mut types = BTreeMap::new();
    for declaration in schemas.iter().flat_map(|schema| &schema.declarations) {
        if declarations
            .insert(
                declaration.id.clone(),
                (declaration.id.clone(), declaration.kind),
            )
            .is_some()
        {
            return Err(Diagnostic::new(
                declaration.span,
                format!("duplicate declaration `{}`", declaration.name),
            ));
        }
        let mut names = BTreeSet::new();
        for member in &declaration.members {
            if !names.insert(&member.name) {
                return Err(Diagnostic::new(
                    member.span,
                    format!("duplicate member `{}`", member.name),
                ));
            }
            validate_placement(declaration, member)?;
            if is_type(&member.definition) {
                if reserved_type(&member.name) {
                    return Err(Diagnostic::new(
                        member.span,
                        format!("reserved type name `{}`", member.name),
                    ));
                }
                types.insert(format!("{}/{}", declaration.id, member.name), member.span);
            }
        }
        if matches!(
            declaration.kind,
            DeclarationKind::System | DeclarationKind::Relationship
        ) && (!declaration.members.is_empty() || !declaration.uses.is_empty())
        {
            return Err(Diagnostic::new(
                declaration.span,
                "systems and relationships have no members in the local compiler slice",
            ));
        }
    }

    for schema in schemas.iter_mut() {
        let context = ResolveContext {
            package: &schema.package,
            declarations: &declarations,
        };
        for declaration in &mut schema.declarations {
            if !matches!(
                declaration.kind,
                DeclarationKind::Interface | DeclarationKind::Behaviour | DeclarationKind::Service
            ) && !declaration.implements.is_empty()
            {
                return Err(Diagnostic::new(
                    declaration.span,
                    "only interfaces, behaviours and services can implement interfaces",
                ));
            }
            let mut contracts = BTreeSet::new();
            for target in &mut declaration.implements {
                let Some((id, kind)) = context.declaration(target) else {
                    return Err(Diagnostic::new(
                        declaration.span,
                        format!("unknown interface `{target}`"),
                    ));
                };
                if *kind != DeclarationKind::Interface {
                    return Err(Diagnostic::new(
                        declaration.span,
                        format!("`{target}` is not an interface"),
                    ));
                }
                if !contracts.insert(id.clone()) {
                    return Err(Diagnostic::new(
                        declaration.span,
                        format!("duplicate implemented interface `{target}`"),
                    ));
                }
                *target = id.clone();
            }
            declaration.implements.sort();

            let mut scope = BTreeMap::new();
            // Component field names do not occupy the value-type namespace.
            let mut occupied: BTreeSet<_> = declaration
                .members
                .iter()
                .filter(|m| !matches!(m.definition, MemberKind::Field { .. }))
                .map(|m| m.name.clone())
                .collect();
            for member in &declaration.members {
                if is_type(&member.definition) {
                    scope.insert(
                        member.name.clone(),
                        format!("{}/{}", declaration.id, member.name),
                    );
                }
            }
            for import in &declaration.uses {
                if reserved_type(&import.alias) || !occupied.insert(import.alias.clone()) {
                    return Err(Diagnostic::new(
                        import.span,
                        format!(
                            "import alias `{}` conflicts with an existing or reserved name",
                            import.alias
                        ),
                    ));
                }
                let Some((id, DeclarationKind::Interface)) = context.declaration(&import.interface)
                else {
                    let hint = if import.interface.contains(':') {
                        " (supply cross-package dependencies using link)"
                    } else {
                        ""
                    };
                    return Err(Diagnostic::new(
                        import.span,
                        format!("unknown type interface `{}`{hint}", import.interface),
                    ));
                };
                let target = format!("{id}/{}", import.name);
                if !types.contains_key(&target) {
                    return Err(Diagnostic::new(
                        import.span,
                        format!(
                            "unknown imported value type `{}.{}`",
                            import.interface, import.name
                        ),
                    ));
                }
                scope.insert(import.alias.clone(), target);
            }
            for member in &mut declaration.members {
                let span = member.span;
                match &mut member.definition {
                    MemberKind::Record { fields }
                    | MemberKind::Function {
                        parameters: fields,
                        result: None,
                    } => {
                        resolve_fields(fields, &scope, &context)?;
                    }
                    MemberKind::Function {
                        parameters,
                        result: Some(result),
                    } => {
                        resolve_fields(parameters, &scope, &context)?;
                        resolve(result, span, &scope, &context)?;
                    }
                    MemberKind::Variant { cases } => {
                        unique(cases.iter().map(|c| c.name.as_str()), span)?;
                        if cases.is_empty() {
                            return Err(Diagnostic::new(
                                span,
                                "variant requires at least one case",
                            ));
                        }
                        for case in cases {
                            if let Some(value) = &mut case.payload {
                                resolve(value, span, &scope, &context)?;
                            }
                        }
                    }
                    MemberKind::Enum { cases } | MemberKind::Flags { cases } => {
                        unique(cases.iter().map(String::as_str), span)?;
                        if cases.is_empty() && matches!(member.definition, MemberKind::Enum { .. })
                        {
                            return Err(Diagnostic::new(span, "enum requires at least one case"));
                        }
                    }
                    MemberKind::Alias { value }
                    | MemberKind::Field { value }
                    | MemberKind::Event { payload: value } => {
                        resolve(value, span, &scope, &context)?;
                    }
                }
            }
            declaration.uses.sort_by(|a, b| a.alias.cmp(&b.alias));
            if declaration.kind != DeclarationKind::Component {
                declaration.members.sort_by(|a, b| a.name.cmp(&b.name));
            }
        }
    }

    validate_type_graph(schemas)?;
    validate_inheritance(schemas)?;
    for schema in schemas {
        schema.declarations.sort_by(|a, b| a.name.cmp(&b.name));
    }
    Ok(())
}

fn is_type(kind: &MemberKind) -> bool {
    matches!(
        kind,
        MemberKind::Record { .. }
            | MemberKind::Enum { .. }
            | MemberKind::Flags { .. }
            | MemberKind::Variant { .. }
            | MemberKind::Alias { .. }
    )
}

fn reserved_type(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "s8"
            | "s16"
            | "s32"
            | "s64"
            | "f32"
            | "f64"
            | "char"
            | "string"
            | "entity-ref"
            | "blob"
            | "list"
            | "tuple"
            | "option"
            | "result"
            | "stream"
            | "behaviour-ref"
            | "service-ref"
    )
}

fn validate_placement(declaration: &Declaration, member: &Member) -> Result<(), Diagnostic> {
    let valid = match declaration.kind {
        DeclarationKind::Interface => !matches!(member.definition, MemberKind::Field { .. }),
        DeclarationKind::Component => matches!(member.definition, MemberKind::Field { .. }),
        DeclarationKind::Behaviour | DeclarationKind::Service => matches!(
            member.definition,
            MemberKind::Function { .. } | MemberKind::Event { .. }
        ),
        DeclarationKind::System | DeclarationKind::Relationship => false,
    };
    if valid {
        Ok(())
    } else {
        Err(Diagnostic::new(
            member.span,
            format!(
                "member `{}` is not allowed in {:?}",
                member.name, declaration.kind
            ),
        ))
    }
}

fn unique<'a>(names: impl Iterator<Item = &'a str>, span: Span) -> Result<(), Diagnostic> {
    let mut found = BTreeSet::new();
    for name in names {
        if !found.insert(name) {
            return Err(Diagnostic::new(
                span,
                format!("duplicate field, parameter or case `{name}`"),
            ));
        }
    }
    Ok(())
}

type Declarations = BTreeMap<String, (String, DeclarationKind)>;
type Scope = BTreeMap<String, String>;

struct ResolveContext<'a> {
    package: &'a str,
    declarations: &'a Declarations,
}

impl ResolveContext<'_> {
    fn declaration(&self, name: &str) -> Option<&(String, DeclarationKind)> {
        if name.contains(':') {
            self.declarations.get(name)
        } else {
            self.declarations.get(&format!("{}/{name}", self.package))
        }
    }
}

fn resolve_fields(
    fields: &mut [Field],
    scope: &Scope,
    context: &ResolveContext<'_>,
) -> Result<(), Diagnostic> {
    unique(
        fields.iter().map(|f| f.name.as_str()),
        fields.first().map_or_else(Span::default, |f| f.span),
    )?;
    for field in fields {
        resolve(&mut field.value, field.span, scope, context)?;
    }
    Ok(())
}

fn resolve(
    value: &mut ValueType,
    span: Span,
    scope: &Scope,
    context: &ResolveContext<'_>,
) -> Result<(), Diagnostic> {
    match value {
        ValueType::Named(name) => {
            *name = scope
                .get(name)
                .ok_or_else(|| Diagnostic::new(span, format!("unknown value type `{name}`")))?
                .clone();
        }
        ValueType::List(inner) | ValueType::Option(inner) | ValueType::Stream(inner) => {
            resolve(inner, span, scope, context)?
        }
        ValueType::Tuple(values) => {
            for inner in values {
                resolve(inner, span, scope, context)?;
            }
        }
        ValueType::Result { ok, error } => {
            for inner in ok.iter_mut().chain(error.iter_mut()) {
                resolve(inner, span, scope, context)?;
            }
        }
        ValueType::BehaviourRef(target) | ValueType::ServiceRef(target) => {
            let Some((id, kind)) = context.declaration(target) else {
                return Err(Diagnostic::new(
                    span,
                    format!("unknown callable reference target `{target}`"),
                ));
            };
            let valid = *kind == DeclarationKind::Interface
                || match value {
                    ValueType::BehaviourRef(_) => *kind == DeclarationKind::Behaviour,
                    _ => *kind == DeclarationKind::Service,
                };
            if !valid {
                return Err(Diagnostic::new(
                    span,
                    "callable reference target has the wrong declaration kind",
                ));
            }
            match value {
                ValueType::BehaviourRef(target) | ValueType::ServiceRef(target) => {
                    *target = id.clone()
                }
                _ => unreachable!("same reference variant"),
            }
        }
        ValueType::Primitive(_) => {}
    }
    Ok(())
}

pub(crate) fn values(member: &Member) -> Vec<&ValueType> {
    match &member.definition {
        MemberKind::Record { fields } => fields.iter().map(|f| &f.value).collect(),
        MemberKind::Variant { cases } => cases.iter().filter_map(|c| c.payload.as_ref()).collect(),
        MemberKind::Alias { value }
        | MemberKind::Field { value }
        | MemberKind::Event { payload: value } => vec![value],
        MemberKind::Function { parameters, result } => parameters
            .iter()
            .map(|f| &f.value)
            .chain(result.iter())
            .collect(),
        MemberKind::Enum { .. } | MemberKind::Flags { .. } => Vec::new(),
    }
}

fn inspect_type(value: &ValueType, named: &mut BTreeSet<String>) -> bool {
    match value {
        ValueType::Named(name) => {
            named.insert(name.clone());
            false
        }
        ValueType::Stream(inner) => {
            inspect_type(inner, named);
            true
        }
        ValueType::List(inner) | ValueType::Option(inner) => inspect_type(inner, named),
        ValueType::Tuple(values) => inspect_types(values, named),
        ValueType::Result { ok, error } => {
            inspect_types(ok.iter().chain(error.iter()).map(Box::as_ref), named)
        }
        _ => false,
    }
}

fn inspect_types<'a>(
    values: impl IntoIterator<Item = &'a ValueType>,
    named: &mut BTreeSet<String>,
) -> bool {
    let mut transient = false;
    for value in values {
        // Inspect every child to collect all nominal dependencies, even after
        // finding a stream. Short-circuiting would hide cycles and unknown uses.
        transient |= inspect_type(value, named);
    }
    transient
}

fn validate_type_graph(schemas: &[Schema]) -> Result<(), Diagnostic> {
    let mut graph = BTreeMap::new();
    let mut direct_transient = BTreeMap::new();
    let mut spans = BTreeMap::new();
    for declaration in schemas.iter().flat_map(|schema| &schema.declarations) {
        for member in &declaration.members {
            if is_type(&member.definition) {
                let id = format!("{}/{}", declaration.id, member.name);
                let mut dependencies = BTreeSet::new();
                let transient = inspect_types(values(member), &mut dependencies);
                spans.insert(id.clone(), member.span);
                direct_transient.insert(id.clone(), transient);
                graph.insert(id, dependencies);
            }
        }
    }
    let order = dependency_order(&graph, &spans, "recursive value type")?;
    let mut transient_types = BTreeSet::new();
    for id in order {
        if direct_transient[&id] || graph[&id].iter().any(|id| transient_types.contains(id)) {
            transient_types.insert(id);
        }
    }
    for declaration in schemas.iter().flat_map(|schema| &schema.declarations) {
        for member in &declaration.members {
            let persistent = declaration.kind == DeclarationKind::Component;
            if persistent || matches!(member.definition, MemberKind::Event { .. }) {
                let mut named = BTreeSet::new();
                let transient = inspect_types(values(member), &mut named)
                    || named.iter().any(|id| transient_types.contains(id));
                if transient {
                    return Err(Diagnostic::new(
                        member.span,
                        "streams are not allowed in component state or event payloads, including through aliases",
                    ));
                }
            }
        }
    }
    Ok(())
}

// Kahn's algorithm avoids stack overflow on long alias or inheritance chains.
pub(crate) fn dependency_order(
    graph: &BTreeMap<String, BTreeSet<String>>,
    spans: &BTreeMap<String, Span>,
    reason: &str,
) -> Result<Vec<String>, Diagnostic> {
    let mut counts = BTreeMap::new();
    let mut reverse: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (id, dependencies) in graph {
        counts.insert(id.as_str(), dependencies.len());
        for dependency in dependencies {
            reverse.entry(dependency).or_default().push(id);
        }
    }
    let mut ready: VecDeque<_> = counts
        .iter()
        .filter_map(|(id, count)| (*count == 0).then_some(*id))
        .collect();
    let mut order = Vec::new();
    while let Some(id) = ready.pop_front() {
        order.push(id.to_owned());
        if let Some(dependents) = reverse.get(id) {
            for dependent in dependents {
                let count = counts
                    .get_mut(dependent)
                    .expect("graph contains all dependent nodes");
                *count -= 1;
                if *count == 0 {
                    ready.push_back(dependent);
                }
            }
        }
    }
    if order.len() != graph.len() {
        let id = counts
            .iter()
            .find(|(_, count)| **count > 0)
            .map(|(id, _)| *id)
            .expect("unprocessed cyclic node");
        return Err(Diagnostic::new(spans[id], format!("{reason}: `{id}`")));
    }
    Ok(order)
}

fn validate_inheritance(schemas: &[Schema]) -> Result<(), Diagnostic> {
    let graph: BTreeMap<_, _> = schemas
        .iter()
        .flat_map(|schema| &schema.declarations)
        .map(|d| (d.id.clone(), d.implements.iter().cloned().collect()))
        .collect();
    let spans = schemas
        .iter()
        .flat_map(|schema| &schema.declarations)
        .map(|d| (d.id.clone(), d.span))
        .collect();
    let order = dependency_order(&graph, &spans, "interface inheritance cycle")?;
    let by_id: BTreeMap<_, _> = schemas
        .iter()
        .flat_map(|schema| &schema.declarations)
        .map(|d| (d.id.as_str(), d))
        .collect();
    let mut contracts: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for id in order {
        let declaration = by_id[id.as_str()];
        let mut names = BTreeMap::new();
        for parent in &declaration.implements {
            for (name, origin) in &contracts[parent] {
                if names
                    .insert(name.clone(), origin.clone())
                    .is_some_and(|existing| existing != *origin)
                {
                    return Err(Diagnostic::new(
                        declaration.span,
                        format!(
                            "inherited callable collision `{name}`; explicit collision rules are not finalized"
                        ),
                    ));
                }
            }
        }
        for member in &declaration.members {
            if matches!(
                member.definition,
                MemberKind::Function { .. } | MemberKind::Event { .. }
            ) && names
                .insert(member.name.clone(), format!("{id}/{}", member.name))
                .is_some()
            {
                return Err(Diagnostic::new(
                    member.span,
                    format!("callable `{}` shadows an inherited member", member.name),
                ));
            }
        }
        contracts.insert(id, names);
    }
    Ok(())
}
