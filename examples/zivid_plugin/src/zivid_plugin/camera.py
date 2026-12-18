"""Synchronous vendor calls; the process runs these on one dedicated thread."""

from pathlib import Path
import tempfile


class CaptureError(Exception):
    """The device or its encoded output could not satisfy the example contract."""


class ZividCamera:
    def __init__(self, settings2d, settings3d, *, serial_number=None, file_camera=None,
                 max_bytes=256 * 1024 * 1024):
        import zivid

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

    def close(self):
        try:
            self.camera.__exit__(None, None, None)
        finally:
            self.app.__exit__(None, None, None)

    def capture(self, method):
        try:
            with tempfile.TemporaryDirectory(prefix="framework-zivid-") as directory:
                if method == "get-color2d":
                    path = Path(directory) / "color.png"
                    with self.camera.capture_2d(self.settings2d) as frame:
                        frame.image_rgba_srgb().save(str(path))
                elif method == "get-zivid-frame":
                    path = Path(directory) / "frame.zdf"
                    with self.camera.capture_2d_3d(self.settings3d) as frame:
                        frame.save(str(path))
                else:
                    raise CaptureError("unknown capture method")
                if not 0 < path.stat().st_size <= self.max_bytes:
                    raise CaptureError("encoded capture exceeds the configured size limit or is empty")
                data = path.read_bytes()
                if method == "get-color2d" and not data.startswith(b"\x89PNG\r\n\x1a\n"):
                    raise CaptureError("camera did not produce PNG content")
                return data
        except CaptureError:
            raise
        except Exception as error:
            raise CaptureError("Zivid capture failed") from error
