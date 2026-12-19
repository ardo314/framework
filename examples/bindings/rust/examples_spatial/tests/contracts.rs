use examples_geometry::linked::examples_units_v1_0_0::{
    millimetres::Millimetres, radians::Radians,
};
use examples_geometry::{position3::Position3, rotation_vector3::RotationVector3};
use examples_spatial::{linked, sample::Value};
use framework_sdk::SdkValue;

#[test]
fn transitive_schema_types_keep_their_native_identity() {
    let distance: Millimetres = linked::examples_units_v1_0_0::millimetres::Millimetres(12.0);
    let position: Position3 = linked::examples_geometry_v1_0_0::position3::Position3 {
        x: distance,
        y: Millimetres(0.0),
        z: Millimetres(0.0),
    };
    let sample = Value {
        frame: "world".into(),
        position,
        rotation: RotationVector3 {
            x: Radians(0.0),
            y: Radians(0.0),
            z: Radians(0.0),
        },
    };
    assert_eq!(Value::from_value(sample.to_value()).unwrap(), sample);

    let schemas = framework_sdk::schema::from_rows(examples_spatial::SCHEMA_ROWS).unwrap();
    assert_eq!(schemas.packages().len(), 3);
    assert_eq!(
        schemas
            .package(linked::examples_units_v1_0_0::PACKAGE_ID)
            .unwrap()
            .fingerprint(),
        linked::examples_units_v1_0_0::PACKAGE_FINGERPRINT
    );
}
