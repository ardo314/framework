/** Shared acceptance for independently built and installed schema packages. */
export async function runPackageBindings(sdk, packages) {
  const { camera, zivid, units, geometry, spatial, diamond } = packages;
  let checks = 0;
  const check = (condition, message) => { if (!condition) throw Error(message); checks++; };
  const rejects = async (action, message) => {
    try { await action(); } catch (error) { check(error instanceof sdk.ValueError, message); return; }
    throw Error(`${message}: accepted invalid composition`);
  };
  const row = async (id, dependencies = []) => {
    const bytes = new TextEncoder().encode(JSON.stringify({ declarations: [], dependencies,
      format: "framework-schema-ir-v0.1", package: id }));
    const prefix = new TextEncoder().encode("framework-schema-sha256-v0.1\0");
    const data = new Uint8Array(prefix.length + bytes.length); data.set(prefix); data.set(bytes, prefix.length);
    const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", data));
    const fingerprint = "sha256:" + Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("");
    return [id, fingerprint, bytes];
  };
  check(zivid.linked.examples_camera_v1_0_0.color2d === camera.color2d, "shared Camera namespace");
  check(zivid.SCHEMAS.packages.length === 2 && zivid.SCHEMAS.fingerprint(camera.PACKAGE_ID) === camera.PACKAGE_FINGERPRINT,
    "Zivid exact Camera fingerprint");
  const Millimetres = units.millimetres.Millimetres, Radians = units.radians.Radians;
  const Position3 = geometry.position3.Position3, Rotation = geometry.rotation_vector3.RotationVector3;
  check(spatial.linked.examples_units_v1_0_0.millimetres.Millimetres === Millimetres, "transitive original Units class");
  const distance = new Millimetres({ value: 3 }), angle = new Radians({ value: 0 });
  const position = new Position3({ x: distance, y: distance, z: distance });
  const sample = new spatial.sample.Value({ frame: "world", position, rotation: new Rotation({ x: angle, y: angle, z: angle }) });
  const scope = new sdk.Scope(1n), codec = new sdk.ValueCodec(spatial.SCHEMAS, scope);
  const decoded = spatial.sample.Value.decode(codec, sample.encode(codec));
  check(decoded.position instanceof Position3 && decoded.position.x instanceof Millimetres, "original classes after runtime conversion");
  check(decoded.position.x.value === 3 && spatial.SCHEMAS.packages.length === 3, "transitive exact reflection graph");
  const measurement = new diamond.measurement.Measurement({ position, distance });
  const diamondCodec = new sdk.ValueCodec(diamond.SCHEMAS, scope);
  const measured = diamond.measurement.Measurement.decode(diamondCodec, measurement.encode(diamondCodec));
  check(measured.distance instanceof Millimetres && measured.position.x instanceof Millimetres, "diamond original class identity");
  check(diamond.SCHEMAS.packages.length === 3, "diamond reflection deduplication");

  const composed = await row("test:compose@1.0.0", [{ fingerprint: units.PACKAGE_FINGERPRINT, package: units.PACKAGE_ID }]);
  await rejects(() => sdk.Bindings.forPackage(composed, [camera.BINDINGS]), "missing direct dependency is rejected");
  const stale = new sdk.Bindings(await sdk.Schemas.fromRows([await row(units.PACKAGE_ID)]));
  await rejects(() => sdk.Bindings.forPackage(composed, [units.BINDINGS, stale]), "same identity with conflicting fingerprints is rejected");
  const duplicate = new sdk.Bindings(units.SCHEMAS);
  class Duplicate extends sdk.ValueBinding {
    static TYPE_ID = Millimetres.TYPE_ID;
    static PACKAGE_FINGERPRINT = Millimetres.PACKAGE_FINGERPRINT;
    static _bindings = duplicate;
  }
  duplicate.register(Duplicate, () => new Duplicate(), {});
  await rejects(() => sdk.Bindings.forPackage(composed, [units.BINDINGS, duplicate]), "duplicate native class from another registry is rejected");
  const pending = sdk.Bindings.forPackage(composed, [units.BINDINGS, units.BINDINGS]);
  composed[2].fill(0);
  check((await pending).schemas.packages.length === 2, "composition snapshots the root before async hashing");
  return { checks };
}

export async function runPackagedZivid(sdk, native, zivid, url, token, browserCall) {
  const owner = await sdk.Client.connect(url, token, { capabilities: [0, 1, 3, 4, 5] });
  try {
    const world = await owner.world(2n), original = await world.lifecycle();
    const entity = await world.createEntity(), contract = zivid.zivid_camera;
    await world.attachBehaviour(entity, contract.TYPE_ID);
    const registration = await native.register(world, contract.CONTRACT, {
      getColor2d: context => Uint8Array.of(Number(context.entity.id % 256n), 2),
      getZividFrame: () => Uint8Array.of(3, 4),
    });
    try {
      if (original.state !== sdk.WorldState.Running) await world.lifecycle(sdk.LifecycleAction.Start);
      await native.ready(world);
      const caller = new contract.Client(world, entity);
      const expected = [[Number(entity.id % 256n), 2], [3, 4]];
      const actual = [[...await caller.getColor2d()], [...await caller.getZividFrame()]];
      if (JSON.stringify(actual) !== JSON.stringify(expected)) throw Error("installed Zivid Node call returned the wrong bytes");
      if (JSON.stringify(await browserCall(entity.id)) !== JSON.stringify(expected)) throw Error("installed Zivid browser call returned the wrong bytes");
    } finally {
      await registration.unregister(); await world.deleteEntity(entity);
      if (original.state === sdk.WorldState.Inactive) await world.lifecycle(sdk.LifecycleAction.Stop);
      else if (original.state === sdk.WorldState.Paused) await world.lifecycle(sdk.LifecycleAction.Pause);
    }
  } finally { owner.close(); }
}
