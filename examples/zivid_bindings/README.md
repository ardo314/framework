# Zivid schema bindings

Typed Python package for the exact `examples:zivid@1.0.0` schema. The generated
package includes the inherited camera contract and its canonical fingerprint.
It depends on the Framework Python SDK.

Install locally from the repository root:

```powershell
python -m pip install ./sdks/python ./examples/zivid_bindings
```

Import the root contract directly:

```python
from examples_zivid import zivid_camera
```

The concrete contract exposes `Client`, `Implementation` and `bind`.
Regenerate its sources with:

```powershell
cargo run -p framework-schema -- generate-python examples/schemas/zivid.framework examples/schemas/camera.framework --package-dir examples/zivid_bindings/src/examples_zivid
```
