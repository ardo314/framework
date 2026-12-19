# Zivid schema bindings

Typed Python package for the exact `examples:zivid@1.0.0` schema. The generated
package references the independently generated Camera contract and its canonical
fingerprint. It depends on the Framework Python SDK and `examples-camera`.

Install locally from the repository root:

```powershell
python -m pip install ./sdks/python ./examples/bindings/py/examples_camera ./examples/bindings/py/examples_zivid
```

Import the root contract directly:

```python
from examples_zivid import zivid_camera
```

The concrete contract exposes `Client`, `Implementation` and `bind`.
Regenerate both binding distributions, including their manifests, with:

```powershell
cargo run -p framework-schema -- generate-python examples/schemas/camera --distribution-dir examples/bindings/py/examples_camera
cargo run -p framework-schema -- generate-python examples/schemas/zivid --distribution-dir examples/bindings/py/examples_zivid
```
