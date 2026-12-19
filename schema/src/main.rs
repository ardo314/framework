use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "Usage: framework-schema check <input> [candidate-directory...]\n       framework-schema compile <input> [candidate-directory...] [--output <file>]\n       framework-schema resolve <directory> [candidate-directory...]\n       framework-schema update <directory> [candidate-directory...]\n       framework-schema link <input>... [--output <file>]\n       framework-schema generate-rust <input>... [--output <file>]\n       framework-schema generate-rust-sdk <input>... [--output <file> | --package-dir <source-dir> | --distribution-dir <directory> | --recursive-dir <directory>]\n       framework-schema generate-python <input>... [--output <file> | --package-dir <source-dir> | --distribution-dir <directory> | --recursive-dir <directory>]\n       framework-schema generate-typescript <input>... [--output <file> | --package-dir <source-dir> | --distribution-dir <directory> | --recursive-dir <directory>]\n       framework-schema generate-packages <root> [dependency...] --recursive-dir <directory>\n       framework-schema scaffold-python <root> [dependency...] [--linked] [--output <file>]\n       framework-schema scaffold-typescript <root> [dependency...] [--linked] [--output <file>]\n       framework-schema scaffold-rust <root> [dependency...] [--linked] [--output <file>]\n\nDirectory inputs discover schema.toml and src files, and resolve local dependencies. Use resolve <directory> or update <directory> to create or refresh schema.lock. Legacy files remain supported. Package directories and scaffolds target the first input package. Package directories contain root exports. Package directories import independent dependency packages. Distribution directories include their native manifest and src. Recursive generation emits the exact dependency closure in language-first directories. Scaffolds import independent packages by default; --linked targets single-file bindings. Scaffolds refuse to overwrite existing files. Output defaults to stdout.";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let Some(command) = args.next() else {
        return Err(USAGE.into());
    };
    if command == "--help" || command == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    if command == "link"
        || command == "generate-rust"
        || command == "generate-rust-sdk"
        || command == "generate-python"
        || command == "generate-typescript"
        || command == "generate-packages"
        || command == "scaffold-python"
        || command == "scaffold-typescript"
        || command == "scaffold-rust"
    {
        return package_command(args.collect(), command.to_str().ok_or(USAGE)?);
    }
    if command == "resolve" || command == "update" {
        return package_command(args.collect(), command.to_str().ok_or(USAGE)?);
    }
    if command != "check" && command != "compile" {
        return Err(USAGE.into());
    }
    let input = PathBuf::from(args.next().ok_or(USAGE)?);
    if input.is_dir() {
        let mut package_args = vec![input.into_os_string()];
        package_args.extend(args);
        return package_command(package_args, command.to_str().ok_or(USAGE)?);
    }
    let output = match args.next() {
        Some(flag) if flag == "--output" && command == "compile" => {
            Some(PathBuf::from(args.next().ok_or(USAGE)?))
        }
        Some(_) => return Err(USAGE.into()),
        None => None,
    };
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    let source =
        fs::read_to_string(&input).map_err(|error| format!("{}: {error}", input.display()))?;
    let compiled = framework_schema::compile(&source)
        .map_err(|error| format!("{}:{error}", input.display()))?;
    if command == "compile" {
        write_output(compiled.to_json()?, output, &[input])?;
    }
    Ok(())
}

fn package_command(
    args: Vec<std::ffi::OsString>,
    command: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut args = args.into_iter();
    let mut inputs = Vec::new();
    let mut output = None;
    let mut package_dir = None;
    let mut distribution_dir = None;
    let mut recursive_dir = None;
    let mut linked_scaffold = false;
    while let Some(arg) = args.next() {
        if arg == "--linked" && command.starts_with("scaffold-") {
            linked_scaffold = true;
            continue;
        }
        if arg == "--output"
            || arg == "--package-dir"
            || arg == "--distribution-dir"
            || arg == "--recursive-dir"
        {
            let path = PathBuf::from(args.next().ok_or(USAGE)?);
            if arg == "--package-dir" {
                package_dir = Some(path);
            } else if arg == "--distribution-dir" {
                distribution_dir = Some(path);
            } else if arg == "--recursive-dir" {
                recursive_dir = Some(path);
            } else {
                output = Some(path);
            }
            if args.next().is_some() {
                return Err(USAGE.into());
            }
            break;
        }
        if arg.to_string_lossy().starts_with('-') {
            return Err(USAGE.into());
        }
        inputs.push(PathBuf::from(arg));
    }
    if inputs.is_empty() {
        return Err(USAGE.into());
    }
    if command == "generate-packages" && recursive_dir.is_none() {
        return Err(USAGE.into());
    }
    if recursive_dir.is_some()
        && !matches!(
            command,
            "generate-packages" | "generate-python" | "generate-rust-sdk" | "generate-typescript"
        )
    {
        return Err(USAGE.into());
    }
    if distribution_dir.is_some()
        && !matches!(
            command,
            "generate-python" | "generate-rust-sdk" | "generate-typescript"
        )
    {
        return Err(USAGE.into());
    }
    if matches!(command, "check" | "resolve" | "update")
        && (output.is_some() || package_dir.is_some())
    {
        return Err(USAGE.into());
    }
    let (compiled, root, protected_inputs) = load_inputs(&inputs, command)?;
    if matches!(command, "check" | "resolve" | "update") {
        return Ok(());
    }
    if let Some(directory) = recursive_dir {
        use framework_schema::NativeLanguage::*;
        let languages: &[_] = match command {
            "generate-python" => &[Python],
            "generate-rust-sdk" => &[Rust],
            "generate-typescript" => &[TypeScript],
            "generate-packages" => &[Python, Rust, TypeScript],
            _ => return Err(USAGE.into()),
        };
        let files = framework_schema::generate_native_packages(&compiled, &root, languages)?;
        return write_package_sources(&directory, files, &protected_inputs);
    }
    if let Some(directory) = distribution_dir {
        let files = match command {
            "generate-python" => framework_schema::generate_python_distribution(&compiled, &root)?,
            "generate-rust-sdk" => framework_schema::generate_rust_distribution(&compiled, &root)?,
            "generate-typescript" => {
                framework_schema::generate_typescript_distribution(&compiled, &root)?
            }
            _ => return Err(USAGE.into()),
        };
        return write_package_sources(&directory, files, &protected_inputs);
    }
    if let Some(directory) = package_dir {
        let sources = match command {
            "generate-python" => Some(framework_schema::generate_python_package(&compiled, &root)?),
            "generate-typescript" => Some(framework_schema::generate_typescript_package(
                &compiled, &root,
            )?),
            "generate-rust-sdk" => Some(framework_schema::generate_rust_sdk_package(
                &compiled, &root,
            )?),
            _ => return Err(USAGE.into()),
        }
        .ok_or("root package not found")?;
        return write_package_sources(&directory, sources, &protected_inputs);
    }
    if command.starts_with("scaffold-") {
        let package = compiled.package(&root).ok_or("root package not found")?;
        if !package.schema().declarations.iter().any(|d| {
            matches!(
                d.kind,
                framework_schema::DeclarationKind::Behaviour
                    | framework_schema::DeclarationKind::Service
            )
        }) {
            return Err("root package has no service or behaviour to scaffold".into());
        }
        let scaffold = if linked_scaffold {
            match command {
                "scaffold-python" => framework_schema::scaffold_python(&compiled, &root),
                "scaffold-typescript" => framework_schema::scaffold_typescript(&compiled, &root),
                "scaffold-rust" => framework_schema::scaffold_rust(&compiled, &root),
                _ => return Err(USAGE.into()),
            }
        } else {
            match command {
                "scaffold-python" => framework_schema::scaffold_python_package(&compiled, &root)?,
                "scaffold-typescript" => {
                    framework_schema::scaffold_typescript_package(&compiled, &root)?
                }
                "scaffold-rust" => framework_schema::scaffold_rust_package(&compiled, &root)?,
                _ => return Err(USAGE.into()),
            }
        };
        if let Some(output) = output {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&output)
                .and_then(|mut file| file.write_all(scaffold.as_bytes()))
                .map_err(|error| format!("{}: {error}", output.display()))?;
        } else {
            print!("{scaffold}");
        }
        return Ok(());
    }
    let content = if command == "generate-typescript" {
        framework_schema::generate_typescript(&compiled)
    } else if command == "generate-python" {
        framework_schema::generate_python(&compiled)
    } else if command == "generate-rust-sdk" {
        framework_schema::generate_rust_sdk(&compiled)
    } else if command == "generate-rust" {
        framework_schema::generate_rust(&compiled)
    } else {
        compiled.to_json()?
    };
    write_output(content, output, &protected_inputs)
}

fn load_inputs(
    inputs: &[PathBuf],
    command: &str,
) -> Result<(framework_schema::CompiledPackages, String, Vec<PathBuf>), Box<dyn std::error::Error>>
{
    let directories = inputs
        .iter()
        .filter(|path| path.is_dir())
        .cloned()
        .collect::<Vec<_>>();
    if directories.len() == inputs.len() {
        let resolved = framework_schema::compile_directory(
            &inputs[0],
            &directories[1..],
            command == "update",
        )?;
        return Ok((resolved.packages, resolved.root, resolved.inputs));
    }
    if command == "resolve" || command == "update" {
        return Err("resolve/update require package directories".into());
    }
    let mut owned = Vec::new();
    let mut protected = inputs.to_vec();
    let mut root = None;
    for input in inputs {
        if input.is_dir() {
            let resolved = framework_schema::compile_directory(input, &directories, false)?;
            if owned.is_empty() {
                root = Some(resolved.root.clone());
            }
            protected.extend(resolved.inputs);
            owned.extend(
                resolved
                    .packages
                    .packages()
                    .iter()
                    .map(|package| (input.display().to_string(), package.source().to_owned())),
            );
        } else {
            let text = fs::read_to_string(input)
                .map_err(|error| format!("{}: {error}", input.display()))?;
            owned.push((input.display().to_string(), text));
        }
    }
    let sources: Vec<_> = owned
        .iter()
        .map(|(name, text)| framework_schema::SchemaSource { name, text })
        .collect();
    let compiled = framework_schema::compile_packages(&sources)?;
    let root = root
        .or_else(|| {
            compiled
                .packages()
                .iter()
                .find(|p| p.source() == owned[0].1)
                .map(|p| p.schema().package.clone())
        })
        .ok_or("root package not found")?;
    Ok((compiled, root, protected))
}

fn write_package_sources<K: AsRef<Path> + Ord>(
    directory: &Path,
    sources: BTreeMap<K, String>,
    inputs: &[PathBuf],
) -> Result<(), Box<dyn std::error::Error>> {
    // Check every destination before changing any generated source.
    let input_paths = inputs
        .iter()
        .map(fs::canonicalize)
        .collect::<Result<Vec<_>, _>>()?;
    for (name, source) in &sources {
        let destination = directory.join(name.as_ref());
        for parent in destination.ancestors().skip(1) {
            if parent.exists() && !parent.is_dir() {
                return Err(
                    format!("output parent is not a directory: {}", parent.display()).into(),
                );
            }
        }
        if destination.exists() {
            if input_paths.contains(&fs::canonicalize(&destination)?) {
                return Err("output must not overwrite the input schema".into());
            }
            let existing = fs::read_to_string(&destination)?;
            let generated = existing.lines().next().is_some_and(|line| {
                line.starts_with("# Generated by framework-schema ")
                    || line.starts_with("# Generated by framework-schema.")
                    || line.starts_with("// Generated by framework-schema ")
                    || line.starts_with("// Generated by framework-schema.")
                    || line.starts_with("// @generated by framework-schema;")
            }) || (destination
                .file_name()
                .is_some_and(|name| name == "package.json")
                && serde_json::from_str::<serde_json::Value>(&existing).is_ok_and(|manifest| {
                    manifest
                        .get("_frameworkGenerated")
                        .and_then(serde_json::Value::as_str)
                        == Some("framework-schema")
                }));
            if !generated && existing != *source {
                return Err(format!("refusing to overwrite {}", destination.display()).into());
            }
        }
    }
    fs::create_dir_all(directory)?;
    for (name, source) in sources {
        let destination = directory.join(name.as_ref());
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(destination, source)?;
    }
    Ok(())
}

fn write_output(
    mut content: String,
    output: Option<PathBuf>,
    inputs: &[PathBuf],
) -> Result<(), Box<dyn std::error::Error>> {
    if !content.ends_with('\n') {
        content.push('\n');
    }
    if let Some(output) = output {
        for input in inputs {
            if output == *input
                || (output.exists() && fs::canonicalize(&output)? == fs::canonicalize(input)?)
            {
                return Err("output must not overwrite the input schema".into());
            }
        }
        fs::write(&output, content).map_err(|error| format!("{}: {error}", output.display()))?;
    } else {
        print!("{content}");
    }
    Ok(())
}
