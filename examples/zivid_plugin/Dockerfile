FROM python:3.14-slim-bookworm

ENV PYTHONUNBUFFERED=1 PYTHONDONTWRITEBYTECODE=1
WORKDIR /build

COPY sdks/python/pyproject.toml sdks/python/
COPY sdks/python/src sdks/python/src
COPY examples/bindings/py/examples_camera examples/bindings/py/examples_camera
COPY examples/bindings/py/examples_zivid examples/bindings/py/examples_zivid
COPY examples/zivid_plugin/pyproject.toml examples/zivid_plugin/
COPY examples/zivid_plugin/src examples/zivid_plugin/src

RUN python -m pip install --no-cache-dir ./sdks/python \
        ./examples/bindings/py/examples_camera \
        ./examples/bindings/py/examples_zivid \
        ./examples/zivid_plugin \
    && python -m pip check \
    && useradd --uid 10001 --create-home plugin

USER plugin
WORKDIR /home/plugin
STOPSIGNAL SIGINT
ENTRYPOINT ["python", "-m", "zivid_plugin", "--no-camera"]
