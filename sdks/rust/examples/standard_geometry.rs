//! Rotate a point about an explicitly chosen right-handed frame's origin.
pub mod bindings {
    include!("standard/geometry_bindings.rs");
}
pub use bindings::examples_geometry_v1_0_0::{
    position3::Position3, rotation_vector3::RotationVector3,
};
pub use bindings::examples_units_v1_0_0::{millimetres::Millimetres, radians::Radians};

/// Apply a right-handed rotation vector to a position, preserving millimetres.
/// The vector's magnitude is the angle in radians; zero is the identity.
/// This example chooses neither an up axis nor a parent/child transform policy.
///
/// # Errors
/// Returns `Error::Value` for non-finite inputs, angle magnitude or output.
pub fn rotate_position(
    position: &Position3,
    rotation: &RotationVector3,
) -> framework_sdk::Result<Position3> {
    let p = [position.x.0, position.y.0, position.z.0];
    let r = [rotation.x.0, rotation.y.0, rotation.z.0];
    if p.iter().chain(r.iter()).any(|v| !v.is_finite()) {
        return Err(framework_sdk::Error::Value);
    }
    let angle = r[0].hypot(r[1]).hypot(r[2]);
    if !angle.is_finite() {
        return Err(framework_sdk::Error::Value);
    }
    let result = if angle == 0.0 {
        p
    } else {
        let axis = r.map(|v| v / angle);
        let (sin, cos) = angle.sin_cos();
        let dot = axis[0] * p[0] + axis[1] * p[1] + axis[2] * p[2];
        let cross = [
            axis[1] * p[2] - axis[2] * p[1],
            axis[2] * p[0] - axis[0] * p[2],
            axis[0] * p[1] - axis[1] * p[0],
        ];
        std::array::from_fn(|i| p[i] * cos + cross[i] * sin + axis[i] * dot * (1.0 - cos))
    };
    if result.iter().any(|v| !v.is_finite()) {
        return Err(framework_sdk::Error::Value);
    }
    Ok(Position3 {
        x: Millimetres(result[0]),
        y: Millimetres(result[1]),
        z: Millimetres(result[2]),
    })
}

#[allow(dead_code)] // Also compiled as a module by the runtime acceptance test.
fn main() -> framework_sdk::Result<()> {
    let position = Position3 {
        x: Millimetres(100.0),
        y: Millimetres(0.0),
        z: Millimetres(0.0),
    };
    let rotation = RotationVector3 {
        x: Radians(0.0),
        y: Radians(0.0),
        z: Radians(std::f64::consts::FRAC_PI_2),
    };
    let rotated = rotate_position(&position, &rotation)?;
    println!(
        "Rotated position (mm): {}, {}, {}",
        rotated.x.0, rotated.y.0, rotated.z.0
    );
    Ok(())
}
