use generated::__framework::{self as fw, Event, SchemaType};
use generated::test_bindings_v1_0_0::{distance, features, handle, mode, names, payload, point, readings, recorder, scalars, sensor, sensor_base, simulated, state};

pub struct TestHost;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    world: u64,
    entity: u64,
    concrete: &'static str,
}

impl fw::Host for TestHost {
    type EntityAddress = (u64, u64);
    type BehaviourAddress = Address;
    type ServiceAddress = Address;
    type Blob = Vec<u8>;
    type Stream<T> = std::vec::IntoIter<T>;
    type Error = &'static str;
    type BehaviourContext = usize;
    type ServiceContext = String;
}

struct Plugin;
impl sensor_base::Calls<TestHost, usize> for Plugin {
    async fn enable(context: usize) -> Result<(), &'static str> {
        assert_eq!(context, 7);
        Ok(())
    }
}
impl sensor::Calls<TestHost, usize> for Plugin {
    async fn read(context: usize) -> Result<Result<point::Point, String>, &'static str> {
        if context == 0 {
            return Err("unavailable");
        }
        if context == 1 {
            return Ok(Err("disabled".into()));
        }
        Ok(Ok(point::Point {
            x: context as f64,
            y: 1.0,
        }))
    }
    async fn colors(
        _: usize,
        input: std::vec::IntoIter<String>,
    ) -> Result<readings::Readings<TestHost>, &'static str> {
        Ok(readings::Readings(
            input
                .map(|text| point::Point {
                    x: text.len() as f64,
                    y: 0.0,
                })
                .collect::<Vec<_>>()
                .into_iter(),
        ))
    }
}
impl simulated::Implementation<TestHost> for Plugin {
    async fn recalibrate(context: usize, offset: i32) -> Result<u64, &'static str> {
        Ok((context as i64 + i64::from(offset)) as u64)
    }
}
impl sensor_base::Calls<TestHost, String> for Plugin {
    async fn enable(context: String) -> Result<(), &'static str> {
        assert_eq!(context, "world");
        Ok(())
    }
}
impl recorder::Implementation<TestHost> for Plugin {
    async fn flush(context: String) -> Result<u64, &'static str> {
        Ok(context.len() as u64)
    }
}

fn ready<F: std::future::Future>(future: F) -> F::Output {
    struct Wake;
    impl std::task::Wake for Wake {
        fn wake(self: std::sync::Arc<Self>) {}
    }
    let waker = std::task::Waker::from(std::sync::Arc::new(Wake));
    let mut context = std::task::Context::from_waker(&waker);
    match std::pin::pin!(future).poll(&mut context) {
        std::task::Poll::Ready(value) => value,
        std::task::Poll::Pending => panic!("fixture futures must complete immediately"),
    }
}

#[test]
fn nominal_values_and_metadata() {
    assert_eq!(
        distance::Distance::TYPE_ID,
        "test:bindings@1.0.0/distance"
    );
    assert_ne!(distance::Distance::TYPE_ID, point::Point::TYPE_ID);
    let scalar = scalars::Scalars {
        boolean: true,
        a: 1,
        b: 2,
        c: 3,
        d: 4,
        e: -1,
        f: -2,
        g: -3,
        h: -4,
        i: 1.5,
        j: 2.5,
        k: 'x',
        pair: (2, "pair".into()),
        single: (3,),
        empty: (),
        optional: None,
        result: Ok(1),
        unit_ok: Err("domain".into()),
        unit_error: Err(()),
        unit: Ok(()),
    };
    assert_eq!(scalar.clone(), scalar);
    let mode = mode::Mode::Self3;
    assert_eq!(mode, mode::Mode::Self3);
    let flags = features::Features {
        read: true,
        r#type: true,
        ..Default::default()
    };
    assert!(flags.read && flags.r#type && !flags.write && !flags.self_);
    let point = payload::Payload::Sample(point::Point { x: 1.0, y: 2.0 });
    assert_eq!(point.clone(), point);
}

#[test]
fn references_preserve_world_and_concrete_target_through_inherited_upcasts() {
    let address = Address {
        world: 4,
        entity: 8,
        concrete: simulated::Type::TYPE_ID,
    };
    let concrete = fw::BehaviourRef::<TestHost, simulated::Type>::new(address.clone());
    // TestHost has no Clone bound; cloning depends on the address alone.
    let contract = concrete.clone().upcast::<sensor_base::Type>();
    assert_eq!(contract.address(), concrete.address());
    assert_eq!(contract.into_address(), address);
    let service = fw::ServiceRef::<TestHost, recorder::Type>::new(Address {
        world: 4,
        entity: 0,
        concrete: recorder::Type::TYPE_ID,
    });
    let value = state::Value::<TestHost> {
        position: point::Point { x: 1.0, y: 2.0 },
        distance: distance::Distance(4.0),
        names: names::Names(vec!["a".into()]),
        handle: handle::Handle {
            target: fw::EntityRef::new((4, 8)),
        },
        entity: fw::EntityRef::new((4, 8)),
        data: vec![1, 2],
        sensor: concrete.upcast::<sensor::Type>(),
        service,
    };
    assert_eq!(value.entity.clone().into_address(), (4, 8));
    assert_eq!(value.handle.target.address(), &(4, 8));
    assert_eq!(
        value.service.upcast::<sensor_base::Type>().address().world,
        4
    );
    assert!(<state::Value<TestHost> as SchemaType>::PACKAGE_FINGERPRINT.starts_with("sha256:"));
}

#[test]
fn stateless_functions_keep_framework_and_domain_errors_distinct() {
    ready(<Plugin as sensor_base::Calls<TestHost, usize>>::enable(7)).unwrap();
    ready(<Plugin as sensor_base::Calls<TestHost, String>>::enable(
        "world".into(),
    ))
    .unwrap();
    assert_eq!(
        ready(<Plugin as sensor::Calls<TestHost, usize>>::read(0)),
        Err("unavailable")
    );
    assert_eq!(
        ready(<Plugin as sensor::Calls<TestHost, usize>>::read(1)),
        Ok(Err("disabled".into()))
    );
    assert_eq!(
        ready(<Plugin as sensor::Calls<TestHost, usize>>::read(7))
            .unwrap()
            .unwrap()
            .x,
        7.0
    );
    assert_eq!(
        ready(<Plugin as simulated::Implementation<TestHost>>::recalibrate(7, -2)),
        Ok(5)
    );
    assert_eq!(
        ready(<Plugin as recorder::Implementation<TestHost>>::flush(
            "world".into()
        )),
        Ok(5)
    );
    let stream = ready(<Plugin as sensor::Calls<TestHost, usize>>::colors(
        7,
        vec!["abc".into()].into_iter(),
    ))
    .unwrap();
    assert_eq!(stream.0.collect::<Vec<_>>()[0].x, 3.0);
    let payload: <sensor::events::Changed as Event<TestHost>>::Payload =
        point::Point { x: 4.0, y: 5.0 };
    assert_eq!(payload.y, 5.0);
    let entity: <sensor::events::EntitySeen as Event<TestHost>>::Payload =
        fw::EntityRef::new((4, 8));
    assert_eq!(entity.into_address(), (4, 8));
    assert_eq!(
        <sensor::events::Changed as Event<TestHost>>::NAME,
        "changed"
    );
}
