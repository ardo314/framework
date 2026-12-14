mod application;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match application::main(std::env::args_os().skip(1).collect()).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            application::event(
                "runtime_error",
                serde_json::json!({"message":error.to_string()}),
            );
            std::process::ExitCode::FAILURE
        }
    }
}
