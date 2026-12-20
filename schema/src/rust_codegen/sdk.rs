use super::*;
impl Generator {
    pub(super) fn sdk_type(&self, ty: &ValueType) -> String {
        self.rust_type(ty, 2)
            .replace("<H>", "<::framework_sdk::SdkHost>")
            .replace("<H,", "<::framework_sdk::SdkHost,")
            .replace("<H as ", "<::framework_sdk::SdkHost as ")
    }
    pub(super) fn sdk_declaration(&self, out: &mut String, declaration: &CanonicalDeclaration) {
        if declaration.kind == DeclarationKind::Component {
            let fields: Vec<_> = declaration
                .members
                .iter()
                .filter_map(|m| {
                    if let MemberKind::Field { value } = &m.definition {
                        Some((m.name.as_str(), value))
                    } else {
                        None
                    }
                })
                .collect();
            self.sdk_codec(
                out,
                &declaration.id,
                "Value",
                self.types[&declaration.id].host,
                None,
                Some(&fields),
            );
            writeln!(
                out,
                "impl ::framework_sdk::Component for Value{} {{}}",
                if self.types[&declaration.id].host {
                    "<::framework_sdk::SdkHost>"
                } else {
                    ""
                }
            )
            .expect("string write");
        }
        for member in &declaration.members {
            if validate::is_type(&member.definition) {
                let id = declaration.id.clone();
                let ty = &self.types[&id];
                let name = ty.path.rsplit("::").next().expect("type path");
                self.sdk_codec(out, &id, name, ty.host, Some(&member.definition), None);
            }
        }
        if matches!(
            declaration.kind,
            DeclarationKind::Interface | DeclarationKind::Behaviour | DeclarationKind::Service
        ) {
            self.sdk_calls(out, declaration);
        }
        if matches!(
            declaration.kind,
            DeclarationKind::Behaviour | DeclarationKind::Service | DeclarationKind::System
        ) {
            self.sdk_instance(out, declaration);
        }
    }
    fn sdk_codec(
        &self,
        out: &mut String,
        id: &str,
        name: &str,
        host: bool,
        definition: Option<&MemberKind>,
        component: Option<&[(&str, &ValueType)]>,
    ) {
        let ty = format!(
            "{name}{}",
            if host {
                "<::framework_sdk::SdkHost>"
            } else {
                ""
            }
        );
        writeln!(out,"impl ::framework_sdk::SdkValue for {ty} {{ fn validate_schema(__world: &::framework_sdk::RemoteWorld) -> ::framework_sdk::Result<()> {{ __world.check_type(Self::TYPE_ID, Self::PACKAGE_FINGERPRINT) }} fn value_type() -> ::framework_sdk::ValueType {{ ::framework_sdk::ValueType::Named({id:?}.into()) }} fn to_value(&self) -> ::framework_sdk::Value {{").expect("string write");
        if component.is_none() {
            write!(out, "::framework_sdk::Value::named({id:?}, ").expect("string write");
        }
        match definition {
            Some(MemberKind::Alias { .. }) => {
                out.push_str("::framework_sdk::SdkValue::to_value(&self.0)")
            }
            Some(MemberKind::Enum { cases }) => {
                out.push_str("::framework_sdk::Value::Enum(match self {");
                let names = names::allocate(
                    cases.iter().map(|c| (c.clone(), names::camel(c))),
                    &["Self"],
                    true,
                );
                for case in cases {
                    write!(out, "Self::{} => {case:?},", names[case]).expect("string write");
                }
                out.push_str("}.into())");
            }
            Some(MemberKind::Flags { cases }) => {
                out.push_str("{ let mut __flags = ::std::collections::BTreeSet::new();");
                for case in cases {
                    writeln!(
                        out,
                        "if self.{} {{ __flags.insert({case:?}.into()); }}",
                        names::snake(case)
                    )
                    .expect("string write");
                }
                out.push_str("::framework_sdk::Value::Flags(__flags) }");
            }
            Some(MemberKind::Variant { cases }) => {
                let names = names::allocate(
                    cases
                        .iter()
                        .map(|c| (c.name.clone(), names::camel(&c.name))),
                    &["Self"],
                    true,
                );
                out.push_str("match self {");
                for case in cases {
                    write!(out,"Self::{}{} => ::framework_sdk::Value::Variant {{ case: {:?}.into(), payload: {} }},",names[&case.name],if case.payload.is_some(){"(__payload)"}else{""},case.name,if case.payload.is_some(){"Some(Box::new(::framework_sdk::SdkValue::to_value(__payload)))"}else{"None"}).expect("string write");
                }
                out.push('}');
            }
            _ => {
                let owned: Vec<_>;
                let fields = if let Some(component) = component {
                    component
                } else {
                    let Some(MemberKind::Record { fields }) = definition else {
                        unreachable!("value kind")
                    };
                    owned = fields.iter().map(|f| (f.name.as_str(), &f.value)).collect();
                    &owned
                };
                out.push_str("::framework_sdk::Value::Record(::std::collections::BTreeMap::from([");
                for (field, _) in fields {
                    write!(
                        out,
                        "({field:?}.into(), ::framework_sdk::SdkValue::to_value(&self.{})),",
                        names::snake(field)
                    )
                    .expect("string write");
                }
                out.push_str("]))");
            }
        }
        if component.is_none() {
            out.push(')');
        }
        out.push_str(
            "}\nfn from_value(__value: ::framework_sdk::Value) -> ::framework_sdk::Result<Self> { ",
        );
        if component.is_none() {
            write!(
                out,
                "let __value = ::framework_sdk::values::unname(__value, {id:?})?;"
            )
            .expect("string write");
        }
        match definition {
            Some(MemberKind::Alias { value }) => {
                writeln!(
                    out,
                    "Ok(Self(<{} as ::framework_sdk::SdkValue>::from_value(__value)?))",
                    self.sdk_type(value)
                )
                .expect("string write");
            }
            Some(MemberKind::Enum { cases }) => {
                let names = names::allocate(
                    cases.iter().map(|c| (c.clone(), names::camel(c))),
                    &["Self"],
                    true,
                );
                out.push_str("let ::framework_sdk::Value::Enum(__case) = __value else { return Err(::framework_sdk::Error::Value) }; match __case.as_str() {");
                for case in cases {
                    write!(out, "{case:?} => Ok(Self::{}),", names[case]).expect("string write");
                }
                out.push_str("_ => Err(::framework_sdk::Error::Value) }");
            }
            Some(MemberKind::Flags { cases }) => {
                out.push_str("let ::framework_sdk::Value::Flags(__flags) = __value else { return Err(::framework_sdk::Error::Value) }; for __flag in &__flags { if ![");
                for case in cases {
                    write!(out, "{case:?},").expect("string write");
                }
                out.push_str("].contains(&__flag.as_str()) { return Err(::framework_sdk::Error::Value) } } Ok(Self {");
                for case in cases {
                    write!(out, "{}: __flags.contains({case:?}),", names::snake(case))
                        .expect("string write");
                }
                out.push_str("})");
            }
            Some(MemberKind::Variant { cases }) => {
                let names = names::allocate(
                    cases
                        .iter()
                        .map(|c| (c.name.clone(), names::camel(&c.name))),
                    &["Self"],
                    true,
                );
                out.push_str("let ::framework_sdk::Value::Variant { case: __case, payload: __payload } = __value else { return Err(::framework_sdk::Error::Value) }; match (__case.as_str(), __payload) {");
                for case in cases {
                    match &case.payload {
                        Some(ty) => {
                            write!(out,"({:?}, Some(__payload)) => Ok(Self::{}(<{} as ::framework_sdk::SdkValue>::from_value(*__payload)?)),",case.name,names[&case.name],self.sdk_type(ty)).expect("string write");
                        }
                        None => {
                            write!(
                                out,
                                "({:?}, None) => Ok(Self::{}),",
                                case.name, names[&case.name]
                            )
                            .expect("string write");
                        }
                    }
                }
                out.push_str("_ => Err(::framework_sdk::Error::Value) }");
            }
            _ => {
                let owned: Vec<_>;
                let fields = if let Some(component) = component {
                    component
                } else {
                    let Some(MemberKind::Record { fields }) = definition else {
                        unreachable!("value kind")
                    };
                    owned = fields.iter().map(|f| (f.name.as_str(), &f.value)).collect();
                    &owned
                };
                out.push_str("let mut __fields = ::framework_sdk::values::fields(__value)?; let __result = Self {");
                for (field, ty) in fields {
                    write!(
                        out,
                        "{}: ::framework_sdk::values::take::<{}>(&mut __fields, {field:?})?,",
                        names::snake(field),
                        self.sdk_type(ty)
                    )
                    .expect("string write");
                }
                out.push_str("}; ::framework_sdk::values::finish(__fields)?; Ok(__result)");
            }
        }
        out.push_str("}\n}\n");
    }
    fn sdk_calls(&self, out: &mut String, declaration: &CanonicalDeclaration) {
        let functions = crate::codegen_methods::functions(declaration, &self.sdk_declarations);
        let methods = names::allocate(
            functions
                .keys()
                .map(|name| (name.clone(), names::snake(name))),
            &["new", "for_entity", "for_service"],
            false,
        );
        out.push_str("pub struct Client { pub target: ::framework_sdk::Callable, pub timeout: ::std::time::Duration } impl Client { pub fn new(target: ::framework_sdk::Callable) -> ::framework_sdk::Result<Self> { target.expect::<Type>()?; Ok(Self { target, timeout: ::std::time::Duration::from_secs(30) }) }");
        match declaration.kind {
            DeclarationKind::Behaviour => out.push_str("pub fn for_entity(world: &::framework_sdk::RemoteWorld, entity: ::framework_sdk::EntityHandle) -> ::framework_sdk::Result<Self> { Self::new(world.callable(Type::TYPE_ID, Some(entity))?) }"),
            DeclarationKind::Service => out.push_str("pub fn for_service(world: &::framework_sdk::RemoteWorld) -> ::framework_sdk::Result<Self> { Self::new(world.callable(Type::TYPE_ID, None)?) }"),
            _ => {}
        }
        for (name, (_, member)) in &functions {
            let MemberKind::Function { parameters, result } = &member.definition else {
                unreachable!("function")
            };
            write!(out, "pub async fn {}(&self", methods[name]).expect("string write");
            for parameter in parameters {
                write!(
                    out,
                    ", {}: {}",
                    names::snake(&parameter.name),
                    self.sdk_type(&parameter.value)
                )
                .expect("string write");
            }
            let result = result
                .as_ref()
                .map(|ty| self.sdk_type(ty))
                .unwrap_or_else(|| "()".into());
            write!(out,") -> ::framework_sdk::Result<::framework_sdk::TypedCall<{result}>> {{  self.target.expect::<Type>()?; let __arguments = ::framework_sdk::Value::Tuple(vec![").expect("string write");
            for parameter in parameters {
                write!(
                    out,
                    "::framework_sdk::SdkValue::to_value(&{}),",
                    names::snake(&parameter.name)
                )
                .expect("string write");
            }
            writeln!(out,"]); Ok(::framework_sdk::TypedCall::new(self.target.start({name:?}, __arguments, self.timeout).await?)) }}").expect("string write");
        }
        out.push_str("}\n");
        if !matches!(
            declaration.kind,
            DeclarationKind::Behaviour | DeclarationKind::Service
        ) {
            return;
        }
        out.push_str("pub async fn register<I: Implementation<::framework_sdk::SdkHost> + Send + Sync + 'static>(world: &::framework_sdk::RemoteWorld) -> ::framework_sdk::Result<::framework_sdk::Registration> { world.check_type(Type::TYPE_ID, Type::PACKAGE_FINGERPRINT)?; world.register(Type::TYPE_ID, |__context, __method, __arguments| async move {  match __method.as_str() {");
        for (name, (owner, member)) in &functions {
            let MemberKind::Function { parameters, .. } = &member.definition else {
                unreachable!("function")
            };
            write!(out,"{name:?} => {{ let mut __arguments = ::framework_sdk::values::elements(__arguments)?.into_iter();").expect("string write");
            for (index, parameter) in parameters.iter().enumerate() {
                write!(out,"let __arg{index} = <{} as ::framework_sdk::SdkValue>::from_value(__arguments.next().ok_or(::framework_sdk::Error::Value)?)?;",self.sdk_type(&parameter.value)).expect("string write");
            }
            let owner_path = if *owner == declaration.id {
                "Implementation<::framework_sdk::SdkHost>".to_owned()
            } else {
                format!(
                    "super::super::{}::Calls<::framework_sdk::SdkHost, ::framework_sdk::CallContext>",
                    self.declarations[*owner]
                )
            };
            write!(out,"if __arguments.next().is_some() {{ return Err(::framework_sdk::Error::Value) }} let __result = <I as {owner_path}>::{}(__context",names::snake(name)).expect("string write");
            for (index, _) in parameters.iter().enumerate() {
                write!(out, ", __arg{index}").expect("string write");
            }
            out.push_str(").await?; Ok(::framework_sdk::SdkValue::to_value(&__result)) },");
        }
        out.push_str("_ => Err(::framework_sdk::Error::Method(__method)) } }).await }\n");
        out.push_str("pub fn bind<I: Implementation<::framework_sdk::SdkHost> + Send + Sync + 'static>() -> ::framework_sdk::PluginBinding { ::framework_sdk::PluginBinding::new(Type::TYPE_ID, |world| Box::pin(register::<I>(world))) }\n");
    }

    fn sdk_instance(&self, out: &mut String, declaration: &CanonicalDeclaration) {
        let functions = crate::codegen_methods::functions(declaration, &self.sdk_declarations);
        let methods = names::allocate(
            functions
                .keys()
                .map(|name| (name.clone(), names::snake(name))),
            &[],
            false,
        );
        out.push_str("pub trait InstanceImplementation: Send + Sync + 'static {\n");
        for (wire, (_, member)) in &functions {
            let MemberKind::Function { parameters, result } = &member.definition else {
                unreachable!("function")
            };
            write!(
                out,
                "fn {}(&self, __context: ::framework_sdk::CallContext",
                methods[wire]
            )
            .unwrap();
            for parameter in parameters {
                write!(
                    out,
                    ", {}: {}",
                    names::snake(&parameter.name),
                    self.sdk_type(&parameter.value)
                )
                .unwrap();
            }
            let result = result
                .as_ref()
                .map_or_else(|| "()".into(), |ty| self.sdk_type(ty));
            writeln!(out, ") -> impl ::core::future::Future<Output = ::framework_sdk::Result<{result}>> + Send;").unwrap();
        }
        out.push_str("}\n");
        out.push_str("pub fn bind_instance<I: InstanceImplementation>(implementation: I) -> ::framework_sdk::InstanceBinding {\n");
        if functions.is_empty() {
            out.push_str("::framework_sdk::InstanceBinding::new(Type::TYPE_ID, Type::PACKAGE_FINGERPRINT, move |_context, method, _arguments| { let _ = &implementation; async move { Err(::framework_sdk::Error::Method(method)) } })\n}\n");
            return;
        }
        out.push_str("let implementation = ::std::sync::Arc::new(implementation);\n::framework_sdk::InstanceBinding::new(Type::TYPE_ID, Type::PACKAGE_FINGERPRINT, move |__context, __method, __arguments| { let implementation = implementation.clone(); async move { match __method.as_str() {\n");
        for (wire, (_, member)) in &functions {
            let MemberKind::Function { parameters, .. } = &member.definition else {
                unreachable!("function")
            };
            write!(out,"{wire:?} => {{ let mut __arguments = ::framework_sdk::values::elements(__arguments)?.into_iter();").unwrap();
            for (index, parameter) in parameters.iter().enumerate() {
                write!(out,"let __arg{index} = <{} as ::framework_sdk::SdkValue>::from_value(__arguments.next().ok_or(::framework_sdk::Error::Value)?)?;",self.sdk_type(&parameter.value)).unwrap();
            }
            write!(out,"if __arguments.next().is_some() {{ return Err(::framework_sdk::Error::Value) }} let __result = implementation.{}(__context", methods[wire]).unwrap();
            for index in 0..parameters.len() {
                write!(out, ", __arg{index}").unwrap();
            }
            out.push_str(").await?; Ok(::framework_sdk::SdkValue::to_value(&__result)) },\n");
        }
        out.push_str("_ => Err(::framework_sdk::Error::Method(__method)) } } })\n}\n");
    }
}
