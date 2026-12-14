use framework_runtime_core::Value;
use framework_runtime_core::network::protocol::{Envelope, Kind, Protocol, op, tuple, types};

#[test]
fn pinned_envelope_bytes_are_bounded_versioned_and_do_not_debug_credentials() {
    let codec = Protocol::new(4096).unwrap();
    let frame = codec
        .request(
            1,
            Some(1),
            op::CREATE_ENTITY,
            &types(vec![]),
            &tuple(vec![]),
        )
        .unwrap();
    let encoded = codec.encode(&frame).unwrap();
    assert_eq!(encoded, [0x86, 1, 0, 1, 0x81, 1, 4, 0x41, 0x80]);
    let decoded = codec.decode(&encoded).unwrap();
    assert_eq!(decoded.kind, Kind::Request);
    assert_eq!(decoded.id, 1);
    assert_eq!(decoded.world, Some(1));
    for end in 0..encoded.len() {
        assert!(codec.decode(&encoded[..end]).is_err());
    }
    let mut trailing = encoded;
    trailing.push(0);
    assert!(codec.decode(&trailing).is_err());
    let too_large = Envelope {
        version: 1,
        kind: Kind::Request,
        id: 2,
        world: Some(1),
        operation: 0,
        body: vec![0; 4096],
    };
    assert!(codec.encode(&too_large).is_err());
    let secret = "test-secret-that-must-not-be-in-debug";
    let secret_frame = Envelope {
        body: secret.as_bytes().into(),
        ..too_large
    };
    assert!(!format!("{secret_frame:?}").contains(secret));
    assert_eq!(
        codec.decode_body(&types(vec![]), &[0x80]).unwrap(),
        Value::Tuple(vec![])
    );
}
