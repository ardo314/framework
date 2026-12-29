use examples_math::{
    affine_matrix4::AffineMatrix4, millimetres::Millimetres, position3::Position3,
    transform_error::TransformError, transform_parent, transform3d, transformation3d,
};
use framework_sdk::{
    CallContext, EntityFilter, Query, QueryDirection, RelationshipMatch, RelationshipStep, SdkHost,
};
use std::collections::HashSet;

type Transform = transformation3d::Value;
type MathResult<T> = Result<T, TransformError>;
type Matrix = [[f64; 4]; 4];
type Vector = [f64; 3];

const IDENTITY: Matrix = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];

fn finite(values: &[f64]) -> MathResult<()> {
    if values.iter().all(|value| value.is_finite()) {
        Ok(())
    } else {
        Err(TransformError::NonFinite)
    }
}

fn coordinates(point: &Position3) -> MathResult<Vector> {
    let values = [point.x.0, point.y.0, point.z.0];
    finite(&values)?;
    Ok(values)
}

fn position(values: Vector) -> MathResult<Position3> {
    finite(&values)?;
    let [x, y, z] = values.map(Millimetres);
    Ok(Position3 { x, y, z })
}

fn rotation(transform: &Transform) -> MathResult<[Vector; 3]> {
    let vector = [
        transform.rotation.x.0,
        transform.rotation.y.0,
        transform.rotation.z.0,
    ];
    finite(&vector)?;
    let angle = vector[0].hypot(vector[1]).hypot(vector[2]);
    finite(&[angle])?;
    if angle == 0.0 {
        return Ok([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]);
    }
    let [x, y, z] = vector.map(|value| value / angle);
    let (sin, cos) = angle.sin_cos();
    let complement = 2. * (angle / 2.).sin().powi(2);
    Ok([
        [
            cos + x * x * complement,
            x * y * complement - z * sin,
            x * z * complement + y * sin,
        ],
        [
            y * x * complement + z * sin,
            cos + y * y * complement,
            y * z * complement - x * sin,
        ],
        [
            z * x * complement - y * sin,
            z * y * complement + x * sin,
            cos + z * z * complement,
        ],
    ])
}

fn scale(transform: &Transform) -> MathResult<Vector> {
    let values = [transform.scale.x, transform.scale.y, transform.scale.z];
    finite(&values)?;
    Ok(values)
}

fn checked_matrix(matrix: Matrix) -> MathResult<Matrix> {
    for row in &matrix {
        finite(row)?;
    }
    Ok(matrix)
}

fn local_matrix(transform: &Transform) -> MathResult<Matrix> {
    let rotate = rotation(transform)?;
    let scale = scale(transform)?;
    let translation = coordinates(&transform.translation)?;
    let mut matrix = IDENTITY;
    for (index, row) in matrix[..3].iter_mut().enumerate() {
        *row = [
            rotate[index][0] * scale[0],
            rotate[index][1] * scale[1],
            rotate[index][2] * scale[2],
            translation[index],
        ];
    }
    checked_matrix(matrix)
}

fn multiply(left: Matrix, right: Matrix) -> MathResult<Matrix> {
    checked_matrix(std::array::from_fn(|row| {
        std::array::from_fn(|column| (0..4).map(|k| left[row][k] * right[k][column]).sum())
    }))
}

fn composed(chain: &[Transform]) -> MathResult<Matrix> {
    chain.iter().rev().try_fold(IDENTITY, |matrix, transform| {
        multiply(matrix, local_matrix(transform)?)
    })
}

fn matrix_value(matrix: Matrix) -> AffineMatrix4 {
    let [row0, row1, row2, row3] = matrix.map(|[a, b, c, d]| (a, b, c, d));
    AffineMatrix4 {
        row0,
        row1,
        row2,
        row3,
    }
}

fn apply(matrix: Matrix, point: &Position3) -> MathResult<Position3> {
    let [x, y, z] = coordinates(point)?;
    position(std::array::from_fn(|index| {
        let [a, b, c, d] = matrix[index];
        a * x + b * y + c * z + d
    }))
}

fn inverse_apply(transform: &Transform, point: Position3) -> MathResult<Position3> {
    let rotate = rotation(transform)?;
    let scale = scale(transform)?;
    if scale.contains(&0.) {
        return Err(TransformError::Singular);
    }
    let point = coordinates(&point)?;
    let translation = coordinates(&transform.translation)?;
    let translated: Vector = std::array::from_fn(|index| point[index] - translation[index]);
    position(std::array::from_fn(|index| {
        (0..3)
            .map(|row| rotate[row][index] * translated[row])
            .sum::<f64>()
            / scale[index]
    }))
}

async fn hierarchy(context: CallContext) -> framework_sdk::Result<MathResult<Vec<Transform>>> {
    let mut entity = context.entity()?;
    let world = context.world;
    let relationship = world.relationship_type(transform_parent::Type::TYPE_ID)?;
    let mut visited = HashSet::new();
    let mut chain = Vec::new();
    loop {
        if !visited.insert(entity) {
            return Ok(Err(TransformError::Cycle));
        }
        let component = match world.get::<Transform>(entity).await {
            Ok(component) => component,
            Err(framework_sdk::Error::Remote { code, .. }) if code == "entity_not_found" => {
                return Ok(Err(TransformError::MissingTransformation));
            }
            Err(error) => return Err(error),
        };
        let Some(transform) = component.value else {
            return Ok(Err(TransformError::MissingTransformation));
        };
        chain.push(transform);
        // A parent is a candidate with an incoming transform-parent edge from this child.
        let parents = world
            .query(&Query {
                related: vec![RelationshipMatch {
                    path: vec![RelationshipStep {
                        relationship: relationship.clone(),
                        direction: QueryDirection::Incoming,
                    }],
                    target: EntityFilter {
                        entities: Some(vec![entity]),
                        ..Default::default()
                    },
                }],
                ..Default::default()
            })
            .await?;
        match parents.as_slice() {
            [] => return Ok(Ok(chain)),
            [parent] => entity = parent.entity,
            _ => return Ok(Err(TransformError::MultipleParents)),
        }
    }
}

pub struct TransformImplementation;

impl transform3d::Implementation<SdkHost> for TransformImplementation {
    async fn get_world_transformation(
        context: CallContext,
    ) -> framework_sdk::Result<MathResult<AffineMatrix4>> {
        Ok(hierarchy(context)
            .await?
            .and_then(|chain| composed(&chain))
            .map(matrix_value))
    }

    async fn to_world(
        context: CallContext,
        point: Position3,
    ) -> framework_sdk::Result<MathResult<Position3>> {
        Ok(hierarchy(context)
            .await?
            .and_then(|chain| apply(composed(&chain)?, &point)))
    }

    async fn to_local(
        context: CallContext,
        point: Position3,
    ) -> framework_sdk::Result<MathResult<Position3>> {
        Ok(hierarchy(context).await?.and_then(|chain| {
            chain.iter().rev().try_fold(point, |current, transform| {
                inverse_apply(transform, current)
            })
        }))
    }
}
