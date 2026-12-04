use framework_runtime_core::{
    EntityFilter, EntityHandle, Error, Presence, Query, QueryDirection, QueryLimits,
    RelationshipMatch, RelationshipStep, Value, WorldId, WorldStore,
};
use framework_schema::{SchemaSource, compile_packages};
use std::collections::BTreeMap;

const PREFIX: &str = "test:queries@1.0.0";
const SCHEMA: &str = "package test:queries@1.0.0; component position { x: u32 } component velocity { x: u32 } component name { text: string } component bytes { data: list<u8> } interface root; interface left implements root; interface right implements root; interface diamond implements left, right; behaviour simulated implements diamond; behaviour hardware implements root; behaviour unrelated; service sampler implements root; relationship parent; relationship contains;";

fn setup() -> (WorldStore, WorldId) {
    let schemas = compile_packages(&[SchemaSource {
        name: "queries.framework",
        text: SCHEMA,
    }])
    .unwrap();
    let mut store = WorldStore::new().unwrap();
    let id = store.create_world().unwrap();
    store
        .world_mut(id)
        .unwrap()
        .install_packages(&schemas)
        .unwrap();
    (store, id)
}
fn value(x: u32) -> Value {
    Value::Record(BTreeMap::from([("x".into(), Value::U32(x))]))
}
fn ids(result: &framework_runtime_core::QueryResult<'_>) -> Vec<EntityHandle> {
    result.rows().iter().map(|row| row.entity).collect()
}

#[test]
fn all_any_none_filters_compose_and_default_matches_identity_only_entities() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let [a, b, c, d] = std::array::from_fn(|_| world.create_entity().unwrap());
    let position = world.component_type(&format!("{PREFIX}/position")).unwrap();
    let velocity = world.component_type(&format!("{PREFIX}/velocity")).unwrap();
    world.set_component(a, &position, value(1)).unwrap();
    world.set_component(a, &velocity, value(2)).unwrap();
    world.set_component(b, &position, value(3)).unwrap();
    world.set_component(c, &velocity, value(4)).unwrap();
    assert_eq!(ids(&world.query(&Query::default()).unwrap()), [a, b, c, d]);
    let query = Query {
        filter: EntityFilter {
            all: vec![Presence::Component(position.clone())],
            any: vec![
                Presence::Component(position.clone()),
                Presence::Component(velocity.clone()),
            ],
            none: vec![Presence::Component(velocity.clone())],
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(ids(&world.query(&query).unwrap()), [b]);
    let any = Query {
        filter: EntityFilter {
            any: vec![
                Presence::Component(position.clone()),
                Presence::Component(velocity),
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(ids(&world.query(&any).unwrap()), [a, b, c]);
    let contradictory = Query {
        filter: EntityFilter {
            all: vec![Presence::Component(position.clone())],
            none: vec![Presence::Component(position)],
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(world.query(&contradictory).unwrap().rows().is_empty());
}

#[test]
fn inherited_diamond_presence_matches_unavailable_attachments_once_without_selecting_implementations()
 {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let [a, b, c] = std::array::from_fn(|_| world.create_entity().unwrap());
    let simulated = world
        .executable_type(&format!("{PREFIX}/simulated"))
        .unwrap();
    let hardware = world
        .executable_type(&format!("{PREFIX}/hardware"))
        .unwrap();
    world.attach_behaviour(a, simulated.id()).unwrap();
    world.attach_behaviour(a, hardware.id()).unwrap();
    world.attach_behaviour(b, hardware.id()).unwrap();
    world
        .attach_behaviour(c, &format!("{PREFIX}/unrelated"))
        .unwrap();
    let interface = Query {
        filter: EntityFilter {
            all: vec![Presence::Interface(format!("{PREFIX}/root"))],
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(ids(&world.query(&interface).unwrap()), [a, b]);
    let concrete = Query {
        filter: EntityFilter {
            all: vec![Presence::Behaviour(simulated.clone())],
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(ids(&world.query(&concrete).unwrap()), [a]);
    let owner = world.connect_execution().unwrap();
    world.register_implementation(owner, &simulated).unwrap();
    assert_eq!(ids(&world.query(&interface).unwrap()), [a, b]);
    world.disconnect_execution(owner).unwrap();
    assert_eq!(ids(&world.query(&interface).unwrap()), [a, b]);
}

#[test]
fn identity_restrictions_and_projection_columns_form_a_single_borrowed_batch() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let [a, b, deleted] = std::array::from_fn(|_| world.create_entity().unwrap());
    let position = world.component_type(&format!("{PREFIX}/position")).unwrap();
    let bytes = world.component_type(&format!("{PREFIX}/bytes")).unwrap();
    world.set_component(a, &position, value(7)).unwrap();
    world
        .set_component(
            a,
            &bytes,
            Value::Record(BTreeMap::from([(
                "data".into(),
                Value::Bytes(vec![42; 1_000_000]),
            )])),
        )
        .unwrap();
    world.delete_entity(deleted).unwrap();
    let query = Query {
        filter: EntityFilter {
            entities: Some(vec![b, a, b, deleted]),
            ..Default::default()
        },
        project: vec![bytes.clone(), position.clone(), bytes.clone()],
        ..Default::default()
    };
    let result = world.query(&query).unwrap();
    assert_eq!(ids(&result), [a, b]);
    assert_eq!(result.columns(), query.project);
    assert_eq!(result.rows()[0].components.len(), 3);
    assert_eq!(result.rows()[0].components[1], Some(&value(7)));
    assert!(std::ptr::eq(
        result.rows()[0].components[0].unwrap(),
        world.component(a, &bytes).unwrap().unwrap()
    ));
    assert!(std::ptr::eq(
        result.rows()[0].components[0].unwrap(),
        result.rows()[0].components[2].unwrap()
    ));
    assert_eq!(result.rows()[1].components, [None, None, None]);
    let empty = Query {
        filter: EntityFilter {
            entities: Some(vec![]),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(world.query(&empty).unwrap().rows().is_empty());
}

#[test]
fn invalid_filters_and_foreign_handles_fail_even_when_no_rows_could_match() {
    let (mut store, a) = setup();
    let b = store.create_world().unwrap();
    let schemas = compile_packages(&[SchemaSource {
        name: "queries.framework",
        text: SCHEMA,
    }])
    .unwrap();
    store
        .world_mut(b)
        .unwrap()
        .install_packages(&schemas)
        .unwrap();
    let foreign = store.world_mut(b).unwrap().create_entity().unwrap();
    let foreign_component = store
        .world(b)
        .unwrap()
        .component_type(&format!("{PREFIX}/position"))
        .unwrap();
    let foreign_behaviour = store
        .world(b)
        .unwrap()
        .executable_type(&format!("{PREFIX}/simulated"))
        .unwrap();
    let world = store.world(a).unwrap();
    for query in [
        Query {
            project: vec![foreign_component.clone()],
            ..Default::default()
        },
        Query {
            filter: EntityFilter {
                all: vec![Presence::Component(foreign_component)],
                ..Default::default()
            },
            ..Default::default()
        },
        Query {
            filter: EntityFilter {
                all: vec![Presence::Behaviour(foreign_behaviour)],
                ..Default::default()
            },
            ..Default::default()
        },
        Query {
            filter: EntityFilter {
                entities: Some(vec![foreign]),
                ..Default::default()
            },
            ..Default::default()
        },
    ] {
        assert!(matches!(
            world.query(&query),
            Err(Error::WorldMismatch { .. })
        ));
    }
    let absent = Query {
        filter: EntityFilter {
            all: vec![Presence::Interface("missing".into())],
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(matches!(world.query(&absent), Err(Error::TypeNotFound(_))));
    let wrong = Query {
        filter: EntityFilter {
            all: vec![Presence::Interface(format!("{PREFIX}/position"))],
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(matches!(
        world.query(&wrong),
        Err(Error::WrongTypeKind { .. })
    ));
    let service = world.executable_type(&format!("{PREFIX}/sampler")).unwrap();
    let wrong_kind = Query {
        filter: EntityFilter {
            all: vec![Presence::Behaviour(service)],
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(matches!(
        world.query(&wrong_kind),
        Err(Error::WrongTypeKind { .. })
    ));
}

#[test]
fn limits_return_errors_instead_of_truncated_or_partially_valid_results() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    world.create_entity().unwrap();
    world.create_entity().unwrap();
    let limits = QueryLimits {
        max_results: 1,
        ..Default::default()
    };
    assert!(matches!(
        world.query_with_limits(&Query::default(), limits),
        Err(Error::QueryLimitExceeded {
            resource: "results",
            limit: 1
        })
    ));
    assert!(matches!(
        world.query_with_limits(
            &Query::default(),
            QueryLimits {
                max_work: 0,
                ..Default::default()
            }
        ),
        Err(Error::QueryLimitExceeded {
            resource: "work",
            limit: 0
        })
    ));
    let position = world.component_type(&format!("{PREFIX}/position")).unwrap();
    let query = Query {
        project: vec![position.clone()],
        ..Default::default()
    };
    assert!(matches!(
        world.query_with_limits(
            &query,
            QueryLimits {
                max_projection_columns: 0,
                ..Default::default()
            }
        ),
        Err(Error::QueryLimitExceeded {
            resource: "projection columns",
            limit: 0
        })
    ));
    let query = Query {
        filter: EntityFilter {
            all: vec![Presence::Component(position)],
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(matches!(
        world.query_with_limits(
            &query,
            QueryLimits {
                max_predicates: 0,
                ..Default::default()
            }
        ),
        Err(Error::QueryLimitExceeded {
            resource: "predicates",
            limit: 0
        })
    ));
    assert_eq!(world.query(&Query::default()).unwrap().rows().len(), 2);
}

#[test]
fn exact_version_component_presence_and_projection_do_not_substitute_types() {
    let (mut store, id) = setup();
    let other = compile_packages(&[SchemaSource {
        name: "other-version.framework",
        text: "package test:queries@2.0.0; component position { x: u32 }",
    }])
    .unwrap();
    let world = store.world_mut(id).unwrap();
    world.install_packages(&other).unwrap();
    let entity = world.create_entity().unwrap();
    let old = world.component_type(&format!("{PREFIX}/position")).unwrap();
    let new = world.component_type("test:queries@2.0.0/position").unwrap();
    world.set_component(entity, &new, value(9)).unwrap();
    let query = Query {
        filter: EntityFilter {
            all: vec![Presence::Component(old.clone())],
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(world.query(&query).unwrap().rows().is_empty());
    let query = Query {
        project: vec![old, new],
        ..Default::default()
    };
    assert_eq!(
        world.query(&query).unwrap().rows()[0].components,
        [None, Some(&value(9))]
    );
}

#[test]
fn local_read_borrow_remains_consistent_until_the_host_releases_its_read_guard() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entity = world.create_entity().unwrap();
    let position = world.component_type(&format!("{PREFIX}/position")).unwrap();
    let velocity = world.component_type(&format!("{PREFIX}/velocity")).unwrap();
    world.set_component(entity, &position, value(1)).unwrap();
    world.set_component(entity, &velocity, value(1)).unwrap();
    let query = Query {
        project: vec![position.clone(), velocity.clone()],
        ..Default::default()
    };
    // The host chooses synchronization. The engine adds no hidden locks or revisions.
    let shared = std::sync::RwLock::new(store);
    std::thread::scope(|scope| {
        let shared = &shared;
        let guard = shared.read().unwrap();
        let result = guard.world(id).unwrap().query(&query).unwrap();
        assert_eq!(
            result.page(0, 1).unwrap().rows()[0].components,
            [Some(&value(1)), Some(&value(1))]
        );
        let (attempted, observed) = std::sync::mpsc::channel();
        let writer = scope.spawn(move || {
            assert!(matches!(
                shared.try_write(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            attempted.send(()).unwrap();
            let mut store = shared.write().unwrap();
            let world = store.world_mut(id).unwrap();
            world.set_component(entity, &position, value(2)).unwrap();
            world.set_component(entity, &velocity, value(2)).unwrap();
        });
        observed.recv().unwrap();
        assert_eq!(
            result.page(0, 1).unwrap().rows()[0].components,
            [Some(&value(1)), Some(&value(1))]
        );
        assert_eq!(
            result.rows()[0].components,
            [Some(&value(1)), Some(&value(1))]
        );
        drop(result);
        drop(guard);
        writer.join().unwrap();
    });
    let guard = shared.read().unwrap();
    assert_eq!(
        guard.world(id).unwrap().query(&query).unwrap().rows()[0].components,
        [Some(&value(2)), Some(&value(2))]
    );
}

#[test]
fn directed_multi_hop_paths_filter_endpoints_and_return_each_root_once() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let [a, b, c, d, target] = std::array::from_fn(|_| world.create_entity().unwrap());
    let contains = world
        .relationship_type(&format!("{PREFIX}/contains"))
        .unwrap();
    let parent = world
        .relationship_type(&format!("{PREFIX}/parent"))
        .unwrap();
    for (source, kind, destination) in [
        (a, &contains, b),
        (a, &contains, c),
        (d, &contains, c),
        (b, &parent, target),
        (c, &parent, target),
    ] {
        world.add_relationship(source, kind, destination).unwrap();
    }
    let position = world.component_type(&format!("{PREFIX}/position")).unwrap();
    world.set_component(a, &position, value(1)).unwrap();
    world.set_component(target, &position, value(9)).unwrap();
    let forward = RelationshipMatch {
        path: vec![
            RelationshipStep {
                relationship: contains.clone(),
                direction: QueryDirection::Outgoing,
            },
            RelationshipStep {
                relationship: parent.clone(),
                direction: QueryDirection::Outgoing,
            },
        ],
        target: EntityFilter {
            all: vec![Presence::Component(position.clone())],
            ..Default::default()
        },
    };
    let query = Query {
        related: vec![forward.clone()],
        project: vec![position.clone()],
        ..Default::default()
    };
    let result = world.query(&query).unwrap();
    assert_eq!(ids(&result), [a, d]);
    // Projection belongs to the root, not to the matched endpoint.
    assert_eq!(result.rows()[0].components, [Some(&value(1))]);
    assert_eq!(result.rows()[1].components, [None]);
    let reverse = Query {
        related: vec![RelationshipMatch {
            path: vec![
                RelationshipStep {
                    relationship: parent,
                    direction: QueryDirection::Incoming,
                },
                RelationshipStep {
                    relationship: contains.clone(),
                    direction: QueryDirection::Incoming,
                },
            ],
            target: EntityFilter {
                entities: Some(vec![a]),
                ..Default::default()
            },
        }],
        ..Default::default()
    };
    assert_eq!(ids(&world.query(&reverse).unwrap()), [target]);
    // Every independent path condition must match; it need not share an endpoint.
    let combined = Query {
        related: vec![
            forward,
            RelationshipMatch {
                path: vec![RelationshipStep {
                    relationship: contains,
                    direction: QueryDirection::Outgoing,
                }],
                target: EntityFilter {
                    entities: Some(vec![b]),
                    ..Default::default()
                },
            },
        ],
        ..Default::default()
    };
    assert_eq!(ids(&world.query(&combined).unwrap()), [a]);
}

#[test]
fn cyclic_paths_use_exact_hop_count_and_work_limits_reject_without_partial_results() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let a = world.create_entity().unwrap();
    let b = world.create_entity().unwrap();
    let parent = world
        .relationship_type(&format!("{PREFIX}/parent"))
        .unwrap();
    world.add_relationship(a, &parent, b).unwrap();
    world.add_relationship(b, &parent, a).unwrap();
    let step = RelationshipStep {
        relationship: parent,
        direction: QueryDirection::Outgoing,
    };
    let mut query = Query {
        filter: EntityFilter {
            entities: Some(vec![a]),
            ..Default::default()
        },
        related: vec![RelationshipMatch {
            path: vec![step.clone(), step.clone()],
            target: EntityFilter {
                entities: Some(vec![a]),
                ..Default::default()
            },
        }],
        ..Default::default()
    };
    assert_eq!(ids(&world.query(&query).unwrap()), [a]);
    query.related[0].path = vec![step.clone()];
    assert!(world.query(&query).unwrap().rows().is_empty());
    query.related[0].path.push(step);
    assert!(matches!(
        world.query_with_limits(
            &query,
            QueryLimits {
                max_path_steps: 1,
                ..Default::default()
            }
        ),
        Err(Error::QueryLimitExceeded {
            resource: "path steps",
            limit: 1
        })
    ));
    assert!(matches!(
        world.query_with_limits(
            &query,
            QueryLimits {
                max_work: 3,
                ..Default::default()
            }
        ),
        Err(Error::QueryLimitExceeded {
            resource: "work",
            limit: 3
        })
    ));
    assert!(matches!(
        world.query_with_limits(
            &query,
            QueryLimits {
                max_predicates: 1,
                ..Default::default()
            }
        ),
        Err(Error::QueryLimitExceeded {
            resource: "predicates",
            limit: 1
        })
    ));
    assert_eq!(ids(&world.query(&query).unwrap()), [a]);
}

#[test]
fn path_validation_runs_before_matching_empty_candidates_or_unreachable_endpoints() {
    let (mut store, a) = setup();
    let b = store.create_world().unwrap();
    let schemas = compile_packages(&[SchemaSource {
        name: "queries.framework",
        text: SCHEMA,
    }])
    .unwrap();
    store
        .world_mut(b)
        .unwrap()
        .install_packages(&schemas)
        .unwrap();
    let foreign = store
        .world(b)
        .unwrap()
        .relationship_type(&format!("{PREFIX}/parent"))
        .unwrap();
    let world = store.world(a).unwrap();
    let mut query = Query {
        related: vec![RelationshipMatch {
            path: vec![],
            target: EntityFilter::default(),
        }],
        ..Default::default()
    };
    assert!(matches!(world.query(&query), Err(Error::EmptyQueryPath)));
    query.related[0].path.push(RelationshipStep {
        relationship: foreign,
        direction: QueryDirection::Outgoing,
    });
    assert!(matches!(
        world.query(&query),
        Err(Error::WorldMismatch { .. })
    ));
    query.related[0].path[0].relationship = world
        .relationship_type(&format!("{PREFIX}/parent"))
        .unwrap();
    query.related[0]
        .target
        .all
        .push(Presence::Interface("missing".into()));
    assert!(matches!(world.query(&query), Err(Error::TypeNotFound(_))));
    query.related[0].target.all.clear();
    assert!(world.query(&query).unwrap().rows().is_empty());
}

#[test]
fn result_pages_preserve_order_and_borrowed_values_with_safe_terminal_boundaries() {
    let (mut store, id) = setup();
    let world = store.world_mut(id).unwrap();
    let entities: Vec<_> = (0..5).map(|_| world.create_entity().unwrap()).collect();
    let position = world.component_type(&format!("{PREFIX}/position")).unwrap();
    world
        .set_component(entities[0], &position, value(3))
        .unwrap();
    let query = Query {
        project: vec![position.clone()],
        ..Default::default()
    };
    let result = world.query(&query).unwrap();
    let mut offset = 0;
    let mut observed = Vec::new();
    loop {
        let page = result.page(offset, 2).unwrap();
        observed.extend(page.rows().iter().map(|row| row.entity));
        match page.next_offset() {
            Some(next) => offset = next,
            None => break,
        }
    }
    assert_eq!(observed, entities);
    let first = result.page(0, 1).unwrap();
    assert!(std::ptr::eq(
        first.rows()[0].components[0].unwrap(),
        world.component(entities[0], &position).unwrap().unwrap()
    ));
    assert_eq!(
        result.page(2, 2).unwrap().rows(),
        result.page(2, 2).unwrap().rows()
    );
    assert!(matches!(
        result.page(0, 0),
        Err(Error::InvalidQueryPageSize)
    ));
    for offset in [entities.len(), usize::MAX] {
        assert!(result.page(offset, usize::MAX).unwrap().rows().is_empty());
        assert_eq!(result.page(offset, usize::MAX).unwrap().next_offset(), None);
    }
    assert_eq!(result.page(1, usize::MAX).unwrap().rows().len(), 4);
    drop(result);
    world.delete_entity(entities[1]).unwrap();
    world
        .set_component(entities[0], &position, value(8))
        .unwrap();
    let added = world.create_entity().unwrap();
    let fresh = world.query(&query).unwrap();
    assert_eq!(
        ids(&fresh),
        [entities[0], entities[2], entities[3], entities[4], added]
    );
    assert_eq!(
        fresh.page(0, 1).unwrap().rows()[0].components,
        [Some(&value(8))]
    );
    let empty = world
        .query(&Query {
            filter: EntityFilter {
                entities: Some(vec![]),
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
    assert!(empty.page(0, 2).unwrap().rows().is_empty());
    assert_eq!(empty.page(0, 2).unwrap().next_offset(), None);
}
