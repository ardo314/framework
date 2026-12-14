//! Runtime-specific test hosting. This crate is never a dependency of an SDK.
pub fn server_capability(
    value: framework_sdk::Capability,
) -> framework_runtime::network::Capability {
    use framework_runtime::network::Capability as Server;
    use framework_sdk::Capability as Client;
    match value {
        Client::Read => Server::Read,
        Client::Write => Server::Write,
        Client::InstallSchema => Server::InstallSchema,
        Client::Lifecycle => Server::Lifecycle,
        Client::Execute => Server::Execute,
        Client::Invoke => Server::Invoke,
    }
}
