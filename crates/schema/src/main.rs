use std::{env, fs, path::PathBuf, process::ExitCode};

const USAGE: &str = "Usage: framework-schema check <input>\n       framework-schema compile <input> [--output <file>]\n       framework-schema link <input>... [--output <file>]\n       framework-schema generate-rust <input>... [--output <file>]\n       framework-schema generate-rust-sdk <input>... [--output <file>]\n       framework-schema generate-python <input>... [--output <file>]\n       framework-schema generate-typescript <input>... [--output <file>]\n\ncheck/compile process a local package; link and generators resolve explicitly supplied packages. Output defaults to stdout.";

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
    while let Some(arg) = args.next() {
        if arg == "--output" {
            output = Some(PathBuf::from(args.next().ok_or(USAGE)?));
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
