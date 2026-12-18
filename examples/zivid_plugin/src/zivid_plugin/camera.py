"""Synchronous vendor calls; the process runs these on one dedicated thread."""

from importlib import import_module
from pathlib import Path
import tempfile
from typing import Callable, ContextManager, Protocol, cast


class _Image(Protocol):
    def save(self, path: str) -> None: ...


class _ColorFrame(Protocol):
    def image_rgba_srgb(self) -> _Image: ...


class _Device(Protocol):
    def capture_2d(self, settings: object) -> ContextManager[_ColorFrame]: ...
    def capture_2d_3d(self, settings: object) -> ContextManager[_Image]: ...
    def __exit__(self, *args: object) -> None: ...


class _Application(Protocol):
    def connect_camera(self, *, serial_number: str | None = None) -> _Device: ...
    def create_file_camera(self, path: str) -> _Device: ...
    def __exit__(self, *args: object) -> None: ...


class _Settings(Protocol):
    def load(self, path: str) -> object: ...


class _Vendor(Protocol):
    def Application(self) -> _Application: ...
    Settings2D: _Settings
    Settings: _Settings


class CaptureError(Exception):
    """The device or its encoded output could not satisfy the example contract."""


class ZividCamera:
    def __init__(self, settings2d: str, settings3d: str, *, serial_number: str | None = None,
                 file_camera: str | None = None, max_bytes: int = 256 * 1024 * 1024) -> None:
        # The vendor extension is loaded lazily; its used API is described above.
        zivid = cast(_Vendor, import_module("zivid"))

        self.max_bytes = max_bytes
        self.app = zivid.Application()
        try:
            self.settings2d = zivid.Settings2D.load(str(settings2d))
            self.settings3d = zivid.Settings.load(str(settings3d))
            self.camera = (self.app.create_file_camera(str(file_camera)) if file_camera else
                           self.app.connect_camera(serial_number=serial_number) if serial_number else
                           self.app.connect_camera())
        except BaseException:
            self.app.__exit__(None, None, None)
            raise

    def close(self) -> None:
        try:
            self.camera.__exit__(None, None, None)
        finally:
            self.app.__exit__(None, None, None)

    def capture_color2d(self) -> bytes:
        def save(path: Path) -> None:
            with self.camera.capture_2d(self.settings2d) as frame:
                frame.image_rgba_srgb().save(str(path))
        data = self._capture("color.png", save)
        if not data.startswith(b"\x89PNG\r\n\x1a\n"):
            raise CaptureError("camera did not produce PNG content")
        return data

    def capture_zivid_frame(self) -> bytes:
        def save(path: Path) -> None:
            with self.camera.capture_2d_3d(self.settings3d) as frame:
                frame.save(str(path))
        return self._capture("frame.zdf", save)

    def _capture(self, filename: str, save: Callable[[Path], None]) -> bytes:
        try:
            with tempfile.TemporaryDirectory(prefix="framework-zivid-") as directory:
                path = Path(directory) / filename
                save(path)
                if not 0 < path.stat().st_size <= self.max_bytes:
                    raise CaptureError("encoded capture exceeds the configured size limit or is empty")
                return path.read_bytes()
        except CaptureError:
            raise
        except Exception as error:
            raise CaptureError("Zivid capture failed") from error
