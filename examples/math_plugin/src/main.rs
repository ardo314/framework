use examples_math::transform3d;

mod transforms;

#[tokio::main]
async fn main() -> framework_sdk::Result<()> {
    framework_sdk::run_plugin(&[transform3d::bind::<transforms::TransformImplementation>()]).await
}
