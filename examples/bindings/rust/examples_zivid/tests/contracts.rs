use examples_camera::color2d;
use examples_zivid::zivid_camera;
use framework_sdk::{CallContext, Result, SdkHost, binding};

struct Camera;

impl color2d::Calls<SdkHost, CallContext> for Camera {
    async fn get_color2d(_context: CallContext) -> Result<Vec<u8>> {
        Ok(vec![1])
    }
}

impl zivid_camera::Implementation<SdkHost> for Camera {
    async fn get_zivid_frame(_context: CallContext) -> Result<Vec<u8>> {
        Ok(vec![2])
    }
}

#[test]
fn zivid_reuses_the_independent_camera_interface() {
    fn implements_camera<T: binding::Implements<color2d::Type>>() {}
    implements_camera::<zivid_camera::Type>();
    let _: framework_sdk::PluginBinding = zivid_camera::bind::<Camera>();
    let _: color2d::Type = examples_zivid::linked::examples_camera_v1_0_0::color2d::Type;

    let schemas = framework_sdk::schema::from_rows(examples_zivid::SCHEMA_ROWS).unwrap();
    assert_eq!(schemas.packages().len(), 2);
    assert_eq!(
        schemas
            .package(examples_camera::PACKAGE_ID)
            .unwrap()
            .fingerprint(),
        examples_camera::PACKAGE_FINGERPRINT
    );
    assert_eq!(
        schemas
            .package(examples_zivid::PACKAGE_ID)
            .unwrap()
            .fingerprint(),
        examples_zivid::PACKAGE_FINGERPRINT
    );
}
