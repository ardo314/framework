use crate::lexer::Token;
use crate::*;

// Bound recursion independently of source size, including malformed signatures.
const MAX_TYPE_DEPTH: usize = 64;

pub(crate) fn parse(tokens: Vec<Token>) -> Result<Schema, Diagnostic> {
    Parser {
        tokens,
        index: 0,
        scope: 0,
    }
    .schema()
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
    scope: usize,
}

impl Parser {
    fn current(&self) -> &Token {
        &self.tokens[self.index]
    }

    fn is(&self, text: &str) -> bool {
        self.current().text == text
    }

    fn take(&mut self) -> Token {
        let token = self.current().clone();
        if self.index + 1 < self.tokens.len() {
            self.index += 1;
        }
        token
    }

    fn eat(&mut self, text: &str) -> bool {
        if self.is(text) {
            self.take();
            true
        } else {
            false
        }
    }

    fn error(&self, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(self.current().span, message)
    }

    fn expect(&mut self, text: &str) -> Result<(), Diagnostic> {
        if self.eat(text) {
            Ok(())
        } else {
            let found = if self.is("") {
                "end of input"
            } else {
                &self.current().text
            };
            Err(self.error(format!("expected `{text}`, found `{found}`")))
        }
    }

    fn identifier(&mut self) -> Result<Token, Diagnostic> {
        let text = &self.current().text;
        let valid = !text.is_empty()
            && text.split('-').all(|part| {
                part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            });
        if valid {
            Ok(self.take())
        } else {
            Err(self.error("expected a lowercase kebab-case identifier"))
        }
    }

    fn schema(&mut self) -> Result<Schema, Diagnostic> {
        let span = self.current().span;
        self.expect("package")?;
        let namespace = self.identifier()?.text;
        self.expect(":")?;
        let name = self.identifier()?.text;
        self.expect("@")?;
        let version_span = self.current().span;
        let mut version = String::new();
        while !self.is(";") && !self.is("") {
            version.push_str(&self.take().text);
        }
        semver::Version::parse(&version).map_err(|error| {
            Diagnostic::new(
                version_span,
                format!("invalid exact package version: {error}"),
            )
        })?;
        self.expect(";")?;
        let package = format!("{namespace}:{name}@{version}");
        let mut schema = Schema {
            span,
            format: "framework-schema-local-v0.1".into(),
            package,
            declarations: Vec::new(),
            imports: Vec::new(),
            dependencies: Vec::new(),
        };
        let mut next_scope = 1;
        while !self.is("") {
            if self.eat("dependency") {
                let package = self.exact_package(";")?;
                self.expect(";")?;
                schema.dependencies.push(package);
            } else if self.eat("fragment") {
                self.scope = next_scope;
                next_scope += 1;
                self.expect("{")?;
                while !self.eat("}") {
                    self.schema_item(&mut schema)?;
                }
                self.scope = 0;
            } else {
                self.schema_item(&mut schema)?;
            }
        }
        Ok(schema)
    }

    fn schema_item(&mut self, schema: &mut Schema) -> Result<(), Diagnostic> {
        if self.eat("use") {
            schema.imports.extend(self.package_uses()?);
        } else if matches!(
            self.current().text.as_str(),
            "record" | "enum" | "flags" | "variant" | "type"
        ) {
            let member = self.member()?;
            schema.declarations.push(Declaration {
                id: format!("{}/{}", schema.package, member.name),
                name: member.name.clone(),
                kind: DeclarationKind::Type,
                implements: Vec::new(),
                span: member.span,
                scope: self.scope,
                members: vec![member],
            });
        } else {
            schema.declarations.push(self.declaration(&schema.package)?);
        }
        Ok(())
    }

    fn declaration(&mut self, package: &str) -> Result<Declaration, Diagnostic> {
        let start = self.take();
        let kind = match start.text.as_str() {
            "interface" => DeclarationKind::Interface,
            "component" => DeclarationKind::Component,
            "behaviour" => DeclarationKind::Behaviour,
            "service" => DeclarationKind::Service,
            "system" => DeclarationKind::System,
            "relationship" => DeclarationKind::Relationship,
            _ => {
                return Err(Diagnostic::new(
                    start.span,
                    "expected interface, component, behaviour, service, system or relationship",
                ));
            }
        };
        let name = self.identifier()?.text;
        let mut declaration = Declaration {
            id: format!("{package}/{name}"),
            name,
            kind,
            implements: Vec::new(),
            members: Vec::new(),
            span: start.span,
            scope: self.scope,
        };
        if self.eat("implements") {
            loop {
                declaration.implements.push(self.declaration_path()?);
                if !self.eat(",") {
                    break;
                }
            }
        }
        if self.eat(";") {
            return Ok(declaration);
        }
        self.expect("{")?;
        while !self.eat("}") {
            if self.is("") {
                return Err(self.error("expected `}` before end of input"));
            }
            if self.is("use")
                && self
                    .tokens
                    .get(self.index + 1)
                    .is_none_or(|t| t.text != ":")
            {
                return Err(self.error(
                    "imports belong at package scope; use namespace:package@version{names};",
                ));
            } else if kind == DeclarationKind::Component {
                let field = self.field()?;
                declaration.members.push(Member {
                    name: field.name,
                    span: field.span,
                    definition: MemberKind::Field { value: field.value },
                });
                if !self.is("}") {
                    self.expect(",")?;
                }
            } else {
                declaration.members.push(self.member()?);
            }
        }
        self.eat(";");
        Ok(declaration)
    }

    fn exact_package(&mut self, end: &str) -> Result<String, Diagnostic> {
        let namespace = self.identifier()?.text;
        self.expect(":")?;
        let package = self.identifier()?.text;
        self.expect("@")?;
        let start = self.current().span;
        let mut version = String::new();
        while !self.is(end) && !self.is("") && !self.is(";") {
            version.push_str(&self.take().text);
        }
        semver::Version::parse(&version).map_err(|error| {
            Diagnostic::new(start, format!("invalid exact dependency version: {error}"))
        })?;
        Ok(format!("{namespace}:{package}@{version}"))
    }

    fn package_uses(&mut self) -> Result<Vec<Use>, Diagnostic> {
        let package = self.exact_package("{")?;
        self.expect("{")?;
        if self.is("}") {
            return Err(self.error("use must import at least one declaration"));
        }
        let mut imports = Vec::new();
        loop {
            let name = self.identifier()?;
            let alias = if self.eat("as") {
                self.identifier()?.text
            } else {
                name.text.clone()
            };
            imports.push(Use {
                alias,
                package: package.clone(),
                scope: self.scope,
                name: name.text,
                span: name.span,
            });
            if self.eat("}") {
                break;
            }
            self.expect(",")?;
            if self.eat("}") {
                break;
            }
        }
        self.expect(";")?;
        Ok(imports)
    }

    fn member(&mut self) -> Result<Member, Diagnostic> {
        let start = self.identifier()?;
        let (name, definition) = match start.text.as_str() {
            "record" => {
                let name = self.identifier()?.text;
                self.expect("{")?;
                let fields = self.fields("}")?;
                (name, MemberKind::Record { fields })
            }
            "enum" | "flags" => {
                let name = self.identifier()?.text;
                self.expect("{")?;
                let mut cases = Vec::new();
                while !self.eat("}") {
                    cases.push(self.identifier()?.text);
                    if !self.is("}") {
                        self.expect(",")?;
                    }
                }
                let definition = if start.text == "enum" {
                    MemberKind::Enum { cases }
                } else {
                    MemberKind::Flags { cases }
                };
                (name, definition)
            }
            "variant" => {
                let name = self.identifier()?.text;
                self.expect("{")?;
                let mut cases = Vec::new();
                while !self.eat("}") {
                    let name = self.identifier()?.text;
                    let payload = if self.eat("(") {
                        let value = self.value_type(0)?;
                        self.expect(")")?;
                        Some(value)
                    } else {
                        None
                    };
                    cases.push(Case { name, payload });
                    if !self.is("}") {
                        self.expect(",")?;
                    }
                }
                (name, MemberKind::Variant { cases })
            }
            "type" => {
                let name = self.identifier()?.text;
                self.expect("=")?;
                let value = self.value_type(0)?;
                self.expect(";")?;
                (name, MemberKind::Alias { value })
            }
            _ => {
                self.expect(":")?;
                let definition = if self.eat("func") {
                    self.expect("(")?;
                    let parameters = self.fields(")")?;
                    let result = if self.eat("->") {
                        Some(self.value_type(0)?)
                    } else {
                        None
                    };
                    MemberKind::Function { parameters, result }
                } else {
                    self.expect("event")?;
                    self.expect("<")?;
                    let payload = self.value_type(0)?;
                    self.expect(">")?;
                    MemberKind::Event { payload }
                };
                self.expect(";")?;
                (start.text, definition)
            }
        };
        Ok(Member {
            name,
            definition,
            span: start.span,
        })
    }

    fn field(&mut self) -> Result<Field, Diagnostic> {
        let name = self.identifier()?;
        self.expect(":")?;
        let value = self.value_type(0)?;
        Ok(Field {
            name: name.text,
            span: name.span,
            value,
        })
    }

    fn fields(&mut self, end: &str) -> Result<Vec<Field>, Diagnostic> {
        let mut fields = Vec::new();
        while !self.eat(end) {
            fields.push(self.field()?);
            if !self.is(end) {
                self.expect(",")?;
            }
        }
        Ok(fields)
    }

    fn value_type(&mut self, depth: usize) -> Result<ValueType, Diagnostic> {
        if depth >= MAX_TYPE_DEPTH {
            return Err(self.error("type nesting exceeds compiler limit of 64"));
        }
        let name = self.identifier()?;
        Ok(match name.text.as_str() {
            "list" | "option" | "stream" => {
                self.expect("<")?;
                let value = Box::new(self.value_type(depth + 1)?);
                self.expect(">")?;
                match name.text.as_str() {
                    "list" => ValueType::List(value),
                    "option" => ValueType::Option(value),
                    _ => ValueType::Stream(value),
                }
            }
            "tuple" => {
                self.expect("<")?;
                let mut values = Vec::new();
                while !self.eat(">") {
                    values.push(self.value_type(depth + 1)?);
                    if !self.is(">") {
                        self.expect(",")?;
                    }
                }
                ValueType::Tuple(values)
            }
            "result" => {
                let mut ok = None;
                let mut error = None;
                if self.eat("<") {
                    if !self.eat("_") {
                        ok = Some(Box::new(self.value_type(depth + 1)?));
                    }
                    if self.eat(",") && !self.eat("_") {
                        error = Some(Box::new(self.value_type(depth + 1)?));
                    }
                    self.expect(">")?;
                }
                ValueType::Result { ok, error }
            }
            "behaviour-ref" | "service-ref" => {
                self.expect("<")?;
                let target = self.declaration_path()?;
                self.expect(">")?;
                if name.text == "behaviour-ref" {
                    ValueType::BehaviourRef(target)
                } else {
                    ValueType::ServiceRef(target)
                }
            }
            "bool" | "u8" | "u16" | "u32" | "u64" | "s8" | "s16" | "s32" | "s64" | "f32"
            | "f64" | "char" | "string" | "entity-ref" | "blob" => ValueType::Primitive(name.text),
            _ => ValueType::Named(name.text),
        })
    }

    // WIT-shaped external path: namespace:package/declaration@exact-version.
    // Store it using the same nominal identity layout as local declarations.
    fn declaration_path(&mut self) -> Result<String, Diagnostic> {
        let first = self.identifier()?.text;
        if !self.eat(":") {
            return Ok(first);
        }
        let package = self.identifier()?.text;
        self.expect("/")?;
        let declaration = self.identifier()?.text;
        self.expect("@")?;
        let start = self.current().span;
        // A SemVer core has three dot-separated numeric tokens. Consume exactly
        // these, then optional prerelease/build identifiers; the next `.{` starts
        // a use list rather than belonging to the version.
        let mut version = String::new();
        for part in 0..3 {
            if part > 0 {
                self.expect(".")?;
                version.push('.');
            }
            let token = self.take();
            if token.text.is_empty() {
                return Err(Diagnostic::new(start, "expected exact dependency version"));
            }
            version.push_str(&token.text);
        }
        // The patch token may include a `-prerelease` suffix because hyphens are
        // identifier characters. Further prerelease/build segments follow dots.
        while self.is("+")
            || (self.is(".")
                && self
                    .tokens
                    .get(self.index + 1)
                    .is_some_and(|t| t.text != "{"))
        {
            version.push_str(&self.take().text);
            let token = self.take();
            if token.text.is_empty() {
                return Err(Diagnostic::new(start, "expected exact dependency version"));
            }
            version.push_str(&token.text);
        }
        semver::Version::parse(&version).map_err(|error| {
            Diagnostic::new(start, format!("invalid exact dependency version: {error}"))
        })?;
        Ok(format!("{first}:{package}@{version}/{declaration}"))
    }
}
