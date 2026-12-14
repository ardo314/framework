use crate::schema::{Field, Member, MemberKind, ValueType};
use crate::{
    Value, ValueError, ValueErrorKind as Kind, WorldId, WorldLimits, data::registry::Registry,
};

#[derive(Clone, Copy)]
enum Expected<'a> {
    Type(&'a ValueType),
    Definition(&'a MemberKind),
    Component(&'a [Member]),
}

struct Frame<'a> {
    expected: Expected<'a>,
    value: &'a Value,
    path: String,
    depth: usize,
}

#[derive(Clone, Copy)]
enum Elements<'a> {
    List(&'a ValueType),
    Tuple(&'a [ValueType]),
}

enum Work<'a> {
    Check(Frame<'a>),
    Sequence {
        elements: Elements<'a>,
        values: &'a [Value],
        index: usize,
        path: String,
        depth: usize,
    },
}

pub(crate) fn component<'a>(
    schemas: &'a Registry,
    world: WorldId,
    members: &'a [Member],
    value: &'a Value,
    limits: WorldLimits,
) -> Result<(), ValueError> {
    run(
        schemas,
        world,
        Expected::Component(members),
        value,
        limits,
        false,
    )
}

pub(crate) fn value<'a>(
    schemas: &'a Registry,
    world: WorldId,
    expected: &'a ValueType,
    value: &'a Value,
    limits: WorldLimits,
) -> Result<(), ValueError> {
    run(
        schemas,
        world,
        Expected::Type(expected),
        value,
        limits,
        false,
    )
}

pub(crate) fn call_value<'a>(
    schemas: &'a Registry,
    world: WorldId,
    expected: &'a ValueType,
    value: &'a Value,
    limits: WorldLimits,
) -> Result<(), ValueError> {
    run(
        schemas,
        world,
        Expected::Type(expected),
        value,
        limits,
        true,
    )
}

fn run<'a>(
    schemas: &'a Registry,
    world: WorldId,
    expected: Expected<'a>,
    value: &'a Value,
    limits: WorldLimits,
    streams: bool,
) -> Result<(), ValueError> {
    let mut validator = Validator {
        streams,
        schemas,
        world,
        limits,
        work: vec![Work::Check(Frame {
            expected,
            value,
            path: "$".into(),
            depth: 0,
        })],
    };
    while let Some(work) = validator.work.pop() {
        match work {
            Work::Check(frame) => validator.check(frame)?,
            Work::Sequence {
                elements,
                values,
                index,
                path,
                depth,
            } => {
                if let Some(value) = values.get(index) {
                    let expected = match elements {
                        Elements::List(element) => element,
                        Elements::Tuple(types) => &types[index],
                    };
                    let child_path = format!("{path}[{index}]");
                    // Retain one cursor, not one work item/path per list element.
                    validator.work.push(Work::Sequence {
                        elements,
                        values,
                        index: index + 1,
                        path,
                        depth,
                    });
                    validator.child(Expected::Type(expected), value, child_path, depth)?;
                }
            }
        }
    }
    Ok(())
}

struct Validator<'a> {
    streams: bool,
    schemas: &'a Registry,
    world: WorldId,
    limits: WorldLimits,
    work: Vec<Work<'a>>,
}

impl<'a> Validator<'a> {
    fn error(path: &str, kind: Kind) -> ValueError {
        ValueError {
            path: path.into(),
            kind,
        }
    }
    fn mismatch(frame: &Frame<'_>, expected: &str) -> ValueError {
        Self::error(
            &frame.path,
            Kind::TypeMismatch {
                expected: expected.into(),
                actual: frame.value.kind(),
            },
        )
    }
    fn child(
        &mut self,
        expected: Expected<'a>,
        value: &'a Value,
        path: String,
        depth: usize,
    ) -> Result<(), ValueError> {
        let next = depth
            .checked_add(1)
            .filter(|depth| *depth <= self.limits.max_value_depth)
            .ok_or_else(|| {
                Self::error(
                    &path,
                    Kind::DepthLimit {
                        limit: self.limits.max_value_depth,
                    },
                )
            })?;
        self.work.push(Work::Check(Frame {
            expected,
            value,
            path,
            depth: next,
        }));
        Ok(())
    }
    fn same_world(&self, path: &str, actual: WorldId) -> Result<(), ValueError> {
        if actual != self.world {
            return Err(Self::error(
                path,
                Kind::CrossWorldReference {
                    expected: self.world,
                    actual,
                },
            ));
        }
        Ok(())
    }
    fn check(&mut self, frame: Frame<'a>) -> Result<(), ValueError> {
        match frame.expected {
            Expected::Component(members) => self.record(
                &frame,
                members.iter().filter_map(|m| {
                    if let MemberKind::Field { value } = &m.definition {
                        Some((m.name.as_str(), value))
                    } else {
                        None
                    }
                }),
            ),
            Expected::Definition(definition) => self.definition(&frame, definition),
            Expected::Type(expected) => self.value_type(&frame, expected),
        }
    }

    fn record(
        &mut self,
        frame: &Frame<'a>,
        fields: impl Iterator<Item = (&'a str, &'a ValueType)> + Clone,
    ) -> Result<(), ValueError> {
        let Value::Record(values) = frame.value else {
            return Err(Self::mismatch(frame, "record"));
        };
        // Compare names before enqueueing any children; no state is mutated.
        for name in values.keys() {
            if !fields.clone().any(|(expected, _)| expected == name) {
                return Err(Self::error(&frame.path, Kind::UnknownField(name.clone())));
            }
        }
        for (name, expected) in fields {
            let value = values
                .get(name)
                .ok_or_else(|| Self::error(&frame.path, Kind::MissingField(name.into())))?;
            self.child(
                Expected::Type(expected),
                value,
                format!("{}[{name:?}]", frame.path),
                frame.depth,
            )?;
        }
        Ok(())
    }
    fn record_fields(&mut self, frame: &Frame<'a>, fields: &'a [Field]) -> Result<(), ValueError> {
        self.record(
            frame,
            fields
                .iter()
                .map(|field| (field.name.as_str(), &field.value)),
        )
    }
    fn payload(
        &mut self,
        frame: &Frame<'a>,
        expected: Option<&'a ValueType>,
        actual: Option<&'a Value>,
    ) -> Result<(), ValueError> {
        match (expected, actual) {
            (Some(expected), Some(value)) => self.child(
                Expected::Type(expected),
                value,
                format!("{}.payload", frame.path),
                frame.depth,
            ),
            (None, None) => Ok(()),
            _ => Err(Self::error(
                &frame.path,
                Kind::PayloadPresence {
                    expected: expected.is_some(),
                    actual: actual.is_some(),
                },
            )),
        }
    }
    fn definition(
        &mut self,
        frame: &Frame<'a>,
        definition: &'a MemberKind,
    ) -> Result<(), ValueError> {
        match definition {
            MemberKind::Record { fields } => self.record_fields(frame, fields),
            MemberKind::Alias { value } => {
                // The alias wrapper was checked by Named; validate its payload
                // against the aliased type at the same nesting level.
                self.work.push(Work::Check(Frame {
                    expected: Expected::Type(value),
                    value: frame.value,
                    path: frame.path.clone(),
                    depth: frame.depth,
                }));
                Ok(())
            }
            MemberKind::Enum { cases } => {
                let Value::Enum(case) = frame.value else {
                    return Err(Self::mismatch(frame, "enum"));
                };
                if !cases.contains(case) {
                    return Err(Self::error(&frame.path, Kind::UnknownCase(case.clone())));
                }
                Ok(())
            }
            MemberKind::Flags { cases } => {
                let Value::Flags(flags) = frame.value else {
                    return Err(Self::mismatch(frame, "flags"));
                };
                for flag in flags {
                    if !cases.contains(flag) {
                        return Err(Self::error(&frame.path, Kind::UnknownCase(flag.clone())));
                    }
                }
                Ok(())
            }
            MemberKind::Variant { cases } => {
                let Value::Variant { case, payload } = frame.value else {
                    return Err(Self::mismatch(frame, "variant"));
                };
                let case = cases
                    .iter()
                    .find(|candidate| candidate.name == *case)
                    .ok_or_else(|| Self::error(&frame.path, Kind::UnknownCase(case.clone())))?;
                self.payload(frame, case.payload.as_ref(), payload.as_deref())
            }
            _ => Err(Self::error(
                &frame.path,
                Kind::MissingDefinition("expected a named value definition".into()),
            )),
        }
    }
    fn value_type(&mut self, frame: &Frame<'a>, expected: &'a ValueType) -> Result<(), ValueError> {
        match expected {
            ValueType::Primitive(name) => self.primitive(frame, name),
            ValueType::Named(expected) => {
                let Value::Named { type_id, value } = frame.value else {
                    return Err(Self::mismatch(frame, "named"));
                };
                if type_id.as_ref() != expected {
                    return Err(Self::error(
                        &frame.path,
                        Kind::NominalMismatch {
                            expected: expected.clone(),
                            actual: type_id.to_string(),
                        },
                    ));
                }
                let definition = self.schemas.definition(expected).ok_or_else(|| {
                    Self::error(&frame.path, Kind::MissingDefinition(expected.clone()))
                })?;
                self.child(
                    Expected::Definition(definition),
                    value,
                    format!("{}.value", frame.path),
                    frame.depth,
                )
            }
            ValueType::List(element) => {
                if let Value::Bytes(_) = frame.value {
                    if matches!(element.as_ref(), ValueType::Primitive(name) if name == "u8") {
                        return Ok(());
                    }
                    return Err(Self::mismatch(frame, "list of non-byte values"));
                }
                let Value::List(values) = frame.value else {
                    return Err(Self::mismatch(frame, "list"));
                };
                self.work.push(Work::Sequence {
                    elements: Elements::List(element),
                    values,
                    index: 0,
                    path: frame.path.clone(),
                    depth: frame.depth,
                });
                Ok(())
            }
            ValueType::Tuple(types) => {
                let Value::Tuple(values) = frame.value else {
                    return Err(Self::mismatch(frame, "tuple"));
                };
                if values.len() != types.len() {
                    return Err(Self::error(
                        &frame.path,
                        Kind::TupleLength {
                            expected: types.len(),
                            actual: values.len(),
                        },
                    ));
                }
                self.work.push(Work::Sequence {
                    elements: Elements::Tuple(types),
                    values,
                    index: 0,
                    path: frame.path.clone(),
                    depth: frame.depth,
                });
                Ok(())
            }
            ValueType::Option(element) => {
                let Value::Option(value) = frame.value else {
                    return Err(Self::mismatch(frame, "option"));
                };
                if let Some(value) = value {
                    self.child(
                        Expected::Type(element),
                        value,
                        format!("{}.some", frame.path),
                        frame.depth,
                    )?;
                }
                Ok(())
            }
            ValueType::Result { ok, error } => {
                let Value::Result(value) = frame.value else {
                    return Err(Self::mismatch(frame, "result"));
                };
                match value {
                    Ok(value) => self.payload(frame, ok.as_deref(), value.as_deref()),
                    Err(value) => self.payload(frame, error.as_deref(), value.as_deref()),
                }
            }
            ValueType::BehaviourRef(expected) => {
                let Value::BehaviourRef(value) = frame.value else {
                    return Err(Self::mismatch(frame, "behaviour-ref"));
                };
                self.same_world(&frame.path, value.entity.world())?;
                self.reference_contract(frame, value.concrete_type(), expected)
            }
            ValueType::ServiceRef(expected) => {
                let Value::ServiceRef(value) = frame.value else {
                    return Err(Self::mismatch(frame, "service-ref"));
                };
                self.same_world(&frame.path, value.world())?;
                self.reference_contract(frame, value.concrete_type(), expected)
            }
            ValueType::Stream(_) if self.streams => {
                if matches!(frame.value, Value::U64(id) if *id != 0) {
                    Ok(())
                } else {
                    Err(Self::mismatch(frame, "nonzero stream handle"))
                }
            }
            ValueType::Stream(_) => Err(Self::error(&frame.path, Kind::StreamInState)),
        }
    }
    fn reference_contract(
        &self,
        frame: &Frame<'_>,
        concrete: &str,
        expected: &str,
    ) -> Result<(), ValueError> {
        if !self.schemas.implements(concrete, expected) {
            return Err(Self::error(
                &frame.path,
                Kind::ReferenceContract {
                    expected: expected.into(),
                    concrete: concrete.into(),
                },
            ));
        }
        Ok(())
    }
    fn primitive(&self, frame: &Frame<'_>, name: &str) -> Result<(), ValueError> {
        if frame.value.kind() != name {
            return Err(Self::mismatch(frame, name));
        }
        match frame.value {
            Value::EntityRef(value) => self.same_world(&frame.path, value.world()),
            Value::Blob(value) => self.same_world(&frame.path, value.world()),
            _ => Ok(()),
        }
    }
}
