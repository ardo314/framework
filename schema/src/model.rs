//! Reflection data shared by the compiler and future runtime consumers.

use serde::Serialize;

/// Source position, excluded from portable reflection output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    /// Index of the source within a multi-source compilation, zero for `compile`.
    pub source: usize,
    /// UTF-8 byte offset.
    pub offset: usize,
    /// One-based line number.
    pub line: usize,
    /// One-based Unicode character column.
    pub column: usize,
}

/// A structured, source-located compiler failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{line}:{column}: {message}", line = .span.line, column = .span.column)]
pub struct Diagnostic {
    /// Position of the offending input.
    pub span: Span,
    /// Human-readable reason for rejection.
    pub message: String,
}

impl Diagnostic {
    pub(crate) fn new(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
        }
    }
}

/// Versioned local-package reflection artifact.
#[derive(Debug, Clone, Serialize)]
pub struct Schema {
    /// Original package-header position, excluded from portable artifacts.
    #[serde(skip)]
    pub span: Span,
    /// Identifies this provisional artifact layout, not the application version.
    pub format: String,
    /// Exact nominal package identity, such as `robotics:sensors@1.0.0`.
    pub package: String,
    /// Top-level declarations, ordered by name after compilation.
    pub declarations: Vec<Declaration>,
    /// Package-scoped lexical imports, excluded from portable reflection.
    #[serde(skip)]
    pub imports: Vec<Use>,
    /// Explicit exact dependencies from a resolved manifest.
    #[serde(skip)]
    pub dependencies: Vec<String>,
}

/// An interface, component, concrete executable type or relationship type.
#[derive(Debug, Clone, Serialize)]
pub struct Declaration {
    /// Local kebab-case name.
    pub name: String,
    /// Fully qualified nominal identity.
    pub id: String,
    /// Kind of declaration.
    pub kind: DeclarationKind,
    /// Direct interface contracts, resolved to nominal IDs.
    pub implements: Vec<String>,
    /// Locally declared types, fields, functions and events.
    pub members: Vec<Member>,
    /// Lexical source fragment within the package.
    #[serde(skip)]
    pub(crate) scope: usize,
    /// Original source position.
    #[serde(skip)]
    pub span: Span,
}

/// Top-level declaration category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeclarationKind {
    /// Package-scoped named value definition (one value member with the same name).
    Type,
    /// Abstract callable contract containing functions and events.
    Interface,
    /// Entity data value.
    Component,
    /// Entity-scoped executable attachment.
    Behaviour,
    /// World-scoped singleton capability.
    Service,
    /// World-scoped processing declaration.
    System,
    /// Typed relationship declaration.
    Relationship,
}

/// An imported declaration from an exact-version package.
#[derive(Debug, Clone, Serialize)]
pub struct Use {
    /// Lexical source fragment within the package.
    #[serde(skip)]
    pub(crate) scope: usize,
    /// Destination local name.
    pub alias: String,
    /// Exact nominal package identity.
    pub package: String,
    /// Source declaration name.
    pub name: String,
    /// Original source position.
    #[serde(skip)]
    pub span: Span,
}

/// A named member of a declaration.
#[derive(Debug, Clone, Serialize)]
pub struct Member {
    /// Local kebab-case name.
    pub name: String,
    /// Member definition.
    #[serde(flatten)]
    pub definition: MemberKind,
    /// Original source position.
    #[serde(skip)]
    pub span: Span,
}

/// Value and callable member definitions.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MemberKind {
    /// Struct-like named value.
    Record { fields: Vec<Field> },
    /// Enumeration with ordered case tags.
    Enum { cases: Vec<String> },
    /// Flags with ordered bit positions.
    Flags { cases: Vec<String> },
    /// Tagged union with optional per-case payloads.
    Variant { cases: Vec<Case> },
    /// Named value-type alias.
    Alias { value: ValueType },
    /// Component field.
    Field { value: ValueType },
    /// Callable member, separate from runtime dispatch mechanics.
    Function {
        parameters: Vec<Field>,
        result: Option<ValueType>,
    },
    /// Typed application notification.
    Event { payload: ValueType },
}

impl MemberKind {
    pub(crate) fn is_value(&self) -> bool {
        matches!(
            self,
            Self::Record { .. }
                | Self::Alias { .. }
                | Self::Enum { .. }
                | Self::Flags { .. }
                | Self::Variant { .. }
        )
    }
}

/// A named record field or function parameter.
#[derive(Debug, Clone, Serialize)]
pub struct Field {
    /// Field or parameter name.
    pub name: String,
    /// Schema value type.
    pub value: ValueType,
    /// Original source position.
    #[serde(skip)]
    pub span: Span,
}

/// An ordered variant case.
#[derive(Debug, Clone, Serialize)]
pub struct Case {
    /// Case name.
    pub name: String,
    /// Optional payload type.
    pub payload: Option<ValueType>,
}

/// Provisional value algebra; named types are resolved to nominal IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum ValueType {
    /// Fixed-width scalar, string, char, entity reference or blob.
    Primitive(String),
    /// Exact nominal value type.
    Named(String),
    /// Homogeneous sequence.
    List(Box<ValueType>),
    /// Ordered heterogeneous product.
    Tuple(Vec<ValueType>),
    /// Optional value.
    Option(Box<ValueType>),
    /// Success and error payloads; a missing payload represents unit.
    Result {
        ok: Option<Box<ValueType>>,
        error: Option<Box<ValueType>>,
    },
    /// Ongoing sequence, allowed only in function signatures.
    Stream(Box<ValueType>),
    /// Exact concrete or abstract behaviour contract.
    BehaviourRef(String),
    /// Exact concrete or abstract service contract.
    ServiceRef(String),
}

impl ValueType {
    /// Visits every node, including nested container types, in source order.
    pub(crate) fn visit<'a>(&'a self, visitor: &mut impl FnMut(&'a Self)) {
        visitor(self);
        match self {
            Self::List(inner) | Self::Option(inner) | Self::Stream(inner) => inner.visit(visitor),
            Self::Tuple(values) => {
                for value in values {
                    value.visit(visitor);
                }
            }
            Self::Result { ok, error } => {
                for value in ok.iter().chain(error.iter()) {
                    value.visit(visitor);
                }
            }
            _ => {}
        }
    }
}
