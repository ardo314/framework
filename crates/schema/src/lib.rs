//! Parser and semantic validation for Framework's provisional extended IDL.
//!
//! This is a local-package compiler slice, not standard WIT or a finalized wire
//! format. External package linking and fingerprints are separate backlog items.

mod lexer;
mod model;
mod parser;
mod validate;

pub use model::*;

/// A schema that passed parsing, name resolution and semantic validation.
#[derive(Debug, Clone)]
pub struct CompiledSchema {
    schema: Schema,
}

impl CompiledSchema {
    /// Returns reflection metadata with fully resolved nominal value names.
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// Emits deterministic JSON for the provisional local reflection format.
    ///
    /// This is not the final canonical IR or a dependency fingerprint input.
    ///
    /// # Errors
    /// Returns an encoding error if serialization fails.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.schema)
    }
}

/// Compiles one complete package from an extended-IDL source string.
///
/// # Errors
/// Returns a source-located diagnostic for malformed input or invalid semantics.
pub fn compile(source: &str) -> Result<CompiledSchema, Diagnostic> {
    let tokens = lexer::lex(source)?;
    let mut schema = parser::parse(tokens)?;
    validate::validate(&mut schema)?;
    Ok(CompiledSchema { schema })
}
