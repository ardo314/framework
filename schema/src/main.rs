use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "Usage: framework-schema check <input>\n       framework-schema compile <input> [--output <file>]\n       framework-schema link <input>... [--output <file>]\n       framework-schema generate-rust <input>... [--output <file>]\n       framework-schema generate-rust-sdk <input>... [--output <file> | --package-dir <source-dir>]\n       framework-schema generate-python <input>... [--output <file> | --package-dir <source-dir>]\n       framework-schema generate-typescript <input>... [--output <file> | --package-dir <source-dir>]\n       framework-schema scaffold-python <root> [dependency...] [--output <file>]\n       framework-schema scaffold-typescript <root> [dependency...] [--output <file>]\n       framework-schema scaffold-rust <root> [dependency...] [--output <file>]\n\ncheck/compile process a local package; link and generators resolve explicitly supplied packages. Package directories and scaffolds target the first input package. Package directories contain the root exports and exact linked dependency source. Scaffolds refuse to overwrite existing files. Output defaults to stdout.";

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
        || command == "scaffold-python"
        || command == "scaffold-typescript"
        || command == "scaffold-rust"
    {
        return package_command(args.collect(), command.to_str().ok_or(USAGE)?);
    }
    if command != "check" && command != "compile" {
        return Err(USAGE.into());
    }
    let input = PathBuf::from(args.next().ok_or(USAGE)?);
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
    while let Some(arg) = args.next() {
        if arg == "--output" || arg == "--package-dir" {
            let path = PathBuf::from(args.next().ok_or(USAGE)?);
            if arg == "--package-dir" {
                package_dir = Some(path);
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
    let owned: Vec<_> = inputs
        .iter()
        .map(|path| {
            fs::read_to_string(path)
                .map(|text| (path.display().to_string(), text))
                .map_err(|error| format!("{}: {error}", path.display()))
        })
        .collect::<Result<_, _>>()?;
    let sources: Vec<_> = owned
        .iter()
        .map(|(name, text)| framework_schema::SchemaSource { name, text })
        .collect();
    let compiled = framework_schema::compile_packages(&sources)?;
    if let Some(directory) = package_dir {
        let root = compiled
            .packages()
            .iter()
            .find(|p| p.source() == owned[0].1)
            .ok_or("root package not found")?;
        let root = &root.schema().package;
        let sources = match command {
            "generate-python" => framework_schema::generate_python_package(&compiled, root),
            "generate-typescript" => framework_schema::generate_typescript_package(&compiled, root),
            "generate-rust-sdk" => framework_schema::generate_rust_sdk_package(&compiled, root),
            _ => return Err(USAGE.into()),
        }
        .ok_or("root package not found")?;
        return write_package_sources(&directory, sources, &inputs);
    }
    if command.starts_with("scaffold-") {
        let package = compiled
            .packages()
            .iter()
            .find(|p| p.source() == owned[0].1)
            .ok_or("root package not found")?;
        if !package.schema().declarations.iter().any(|d| {
            matches!(
                d.kind,
                framework_schema::DeclarationKind::Behaviour
                    | framework_schema::DeclarationKind::Service
            )
        }) {
            return Err("root package has no service or behaviour to scaffold".into());
        }
        let root = &package.schema().package;
        let scaffold = match command {
            "scaffold-python" => framework_schema::scaffold_python(&compiled, root),
            "scaffold-typescript" => framework_schema::scaffold_typescript(&compiled, root),
            "scaffold-rust" => framework_schema::scaffold_rust(&compiled, root),
            _ => return Err(USAGE.into()),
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
    write_output(content, output, &inputs)
}

fn write_package_sources(
    directory: &Path,
    sources: framework_schema::PackageSources,
    inputs: &[PathBuf],
) -> Result<(), Box<dyn std::error::Error>> {
    // Check every destination before changing any generated source.
    let input_paths = inputs
        .iter()
        .map(fs::canonicalize)
        .collect::<Result<Vec<_>, _>>()?;
    for (name, source) in &sources {
        let destination = directory.join(name);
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
            });
            if !generated && existing != *source {
                return Err(format!("refusing to overwrite {}", destination.display()).into());
            }
        }
    }
    fs::create_dir_all(directory)?;
    for (name, source) in sources {
        fs::write(directory.join(name), source)?;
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
