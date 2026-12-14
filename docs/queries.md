# Local structural queries and pages

This document describes the runtime's internal implementation. Rust snippets refer
to private app/test code, not an importable library API. Applications use the
[SDKs](rust-sdk.md) and [standalone executable](runtime.md).

`World::query` reads matching entities and their requested component columns in one
local operation. It returns borrowed component values, so large payloads are not
copied. The immutable world borrow prevents mutation while returned rows are in use.
Hosts choose their own synchronization around world access. The same read guard must
cover the entire operation and all uses of its borrowed result. This guarantees a
consistent local read, without prescribing a network snapshot or subscription.
Component revision tokens can be read under that same guard with
`component_with_revision`; see [mutations.md](mutations.md).

`Query::filter` combines `EntityFilter::all`, `any` and `none` lists. Every `all`
predicate must match, no `none` predicate may match, and a nonempty `any` list requires
at least one match. Empty lists impose no restriction. Predicates test exact component
presence, concrete behaviour attachment presence, or attachment of any behaviour
implementing an exact interface, including transitive inheritance. Availability does
not affect structural membership; inheritance diamonds and multiple implementing
attachments still return each entity once. Interfaces do not select an implementation.

An optional `entities` list restricts roots by world-bound entity address. `None`
means unrestricted, `Some(empty)` matches nothing, duplicate addresses do not duplicate
rows, and deleted local identities are absent from results. Foreign world handles
are errors. All schemas, projection columns and filter handles are validated before
matching, even for an empty world or a filter that could match nothing.

`Query::project` names exact component types in tuple order. Each row has an entity
and a `Vec<Option<&Value>>` in that order. Missing components become `None`; projection
does not implicitly require presence. Repeated columns are retained. Results use
ascending local entity identity. Combining an entity restriction with projection
provides a batch read without separate per-entity component calls. Arbitrary component
field predicates are not supported.

```rust
use crate::{EntityFilter, Presence, Query, Value, WorldStore};
use framework_schema::{SchemaSource, compile_packages};
use std::collections::BTreeMap;

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let schemas = compile_packages(&[SchemaSource {
    name: "query.framework",
    text: "package demo:query@1.0.0; component counter { value: u64 }",
}])?;
let mut store = WorldStore::new()?;
let id = store.create_world()?;
let world = store.world_mut(id)?;
world.install_packages(&schemas)?;
let entity = world.create_entity()?;
let counter = world.component_type("demo:query@1.0.0/counter")?;
world.set_component(entity, &counter, Value::Record(BTreeMap::from([
    ("value".into(), Value::U64(7)),
])))?;
let query = Query {
    filter: EntityFilter {
        all: vec![Presence::Component(counter.clone())],
        ..Default::default()
    },
    project: vec![counter],
    ..Default::default()
};
let result = world.query(&query)?;
assert_eq!(result.rows()[0].entity, entity);
assert!(result.rows()[0].components[0].is_some());
# Ok(())
# }
```

`Query::related` contains independent relationship conditions, all of which must
match. Each `RelationshipMatch` has a nonempty `path` of `RelationshipStep` values
and a structural `target` filter. Every step specifies an exact relationship type
and `Outgoing` or `Incoming` direction. A root matches when the path reaches at least
one endpoint matching that filter. Each root appears once, including when several
paths or endpoints match. Projection still reads root components. Multiple conditions
need not share an endpoint.

Paths follow exactly the stated number of hops. Cycles/self-edges are permitted;
endpoints are deduplicated at each hop, without preventing a later hop from revisiting
an entity. There is no unlimited recursive traversal. Types and endpoint filters
are checked even if no roots or paths could match.

```rust
use crate::{EntityFilter, Query, QueryDirection, RelationshipMatch,
    RelationshipStep, WorldStore};
use framework_schema::{SchemaSource, compile_packages};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let schemas = compile_packages(&[SchemaSource {
    name: "path.framework",
    text: "package demo:path@1.0.0; relationship part-of;",
}])?;
let mut store = WorldStore::new()?;
let id = store.create_world()?;
let world = store.world_mut(id)?;
world.install_packages(&schemas)?;
let wheel = world.create_entity()?;
let car = world.create_entity()?;
let kind = world.relationship_type("demo:path@1.0.0/part-of")?;
world.add_relationship(wheel, &kind, car)?;
let query = Query {
    related: vec![RelationshipMatch {
        path: vec![RelationshipStep { relationship: kind, direction: QueryDirection::Outgoing }],
        target: EntityFilter { entities: Some(vec![car]), ..Default::default() },
    }],
    ..Default::default()
};
let result = world.query(&query)?;
let page = result.page(0, 10)?;
assert_eq!(page.rows()[0].entity, wheel);
assert_eq!(page.next_offset(), None);
# Ok(())
# }
```

`QueryResult::page(offset, size)` exposes pages over the already materialized result.
It returns a `QueryPage` with a borrowed row slice and an optional next offset in that
same result. A zero size is rejected; offsets at/past the end return an empty terminal
page. Re-reading a page preserves membership, ordering and values, without cloning
payloads. Paging does not rerun matching or relax result limits.

This is the initial simple local policy. Pagination lives on the result, apart from
matching/traversal, so a later implementation can change the read/paging strategy.
Offsets specify no wire cursor or revision format. The result and any used page rows
retain the immutable world borrow; a host holding a read lock must release it before
writes can proceed. Do not retain such a guard across network requests or application
execution. Drop the local result, apply mutations, and run a fresh query to see new
membership/values. Retained owned snapshots and live network pagination are not
implemented by this API and are not promised here.

```compile_fail
use crate::{Query, World};
fn cannot_mutate_between_pages(world: &mut World, query: &Query) {
    let result = world.query(query).unwrap();
    world.create_entity().unwrap(); // result still borrows the world
    let _next_page = result.page(0, 10).unwrap();
}
```

`query_with_limits` accepts `QueryLimits`. Defaults allow 1,024 structural predicates,
restricted identities and relationship conditions combined; 128 projection columns;
100,000 result rows; 32 total path steps; and 1,000,000 work visits.
Visits count entity/predicate evaluations, interface metadata candidates, path-frontier
visits and traversed edges (including duplicates before deduplication). These
are local resource guards, not wall-clock or payload-byte limits. Exceeding a guard
returns `QueryLimitExceeded`, never a successful truncated result. Preparing inherited
interface predicates inspects metadata once per predicate rather than per result row.

