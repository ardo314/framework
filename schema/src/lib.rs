//! Parser and semantic validation for Framework's provisional extended IDL.
//!
//! This is an extended-IDL compiler, not standard WIT or a finalized wire format.
//! Local reflection and linked canonical artifacts have separate versioned formats.

mod artifact;
mod codegen_methods;
mod directory;
mod lexer;
mod linker;
mod model;
mod native_package;
mod parser;
mod python_codegen;
mod rust_codegen;
mod rust_names;
mod typescript_codegen;
mod validate;
/// Shared contracts used by SDK-enabled generated bindings.
pub mod rust_binding {
    include!("rust_support.rs.txt");
    pub use __framework::*;
}

pub use artifact::{
    CanonicalDeclaration, CanonicalSchema, CompiledPackage, CompiledPackages, PackageDependency,
};
pub use directory::{DirectoryCompilation, DirectoryError, compile_directory, read_directory};
pub use linker::{PackageError, SchemaSource, compile_packages};
pub use model::*;
pub use native_package::{NativeLanguage, NativePackageError, generate_native_packages};
pub use python_codegen::{
    PythonPackageError, generate_python, generate_python_distribution, generate_python_package,
    scaffold_python, scaffold_python_package,
};
pub use rust_codegen::{
    RustPackageError, generate_rust, generate_rust_distribution, generate_rust_sdk,
    generate_rust_sdk_package, scaffold_rust, scaffold_rust_package,
};
pub use typescript_codegen::{
    TypeScriptPackageError, generate_typescript, generate_typescript_distribution,
    generate_typescript_package, scaffold_typescript, scaffold_typescript_package,
};

/// Generated source files relative to the language package's source root.
pub type PackageSources = std::collections::BTreeMap<&'static str, String>;

/// Generated files relative to the root of an installable native distribution.
pub type DistributionFiles = std::collections::BTreeMap<std::path::PathBuf, String>;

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
