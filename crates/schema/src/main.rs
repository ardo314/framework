use std::{env, fs, path::PathBuf, process::ExitCode};

const USAGE: &str = "Usage: framework-schema check <input>\n       framework-schema compile <input> [--output <file>]\n\nCompiles one local package of provisional Framework IDL. Output defaults to stdout.";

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
        let mut json = compiled.to_json()?;
        json.push('\n');
        if let Some(output) = output {
            if output == input
                || (output.exists() && fs::canonicalize(&output)? == fs::canonicalize(&input)?)
            {
                return Err("output must not overwrite the input schema".into());
            }
            fs::write(&output, json).map_err(|error| format!("{}: {error}", output.display()))?;
        } else {
            print!("{json}");
        }
    }
    Ok(())
}
