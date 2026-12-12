"""World-scoped immutable content, uploaded and read in bounded chunks."""

from dataclasses import dataclass
import hashlib
import re

from .errors import HttpError, ProtocolError, ValueError
from .http import CHUNK, digest_header, length_header
from .values import Blob


@dataclass(frozen=True)
class BlobRange:
    data: bytes
    offset: int
    total: int


class Blobs:
    def __init__(self, world):
        self.world = world

    def _http(self):
        self.world._client._check()
        http = self.world._client._http
        if http is None:
            raise ValueError("blob access requires negotiated HTTP support")
        return http

    def _path(self, blob):
        if (type(blob) is not Blob or blob.scope is not self.world._scope
                or type(blob.key) is not bytes or len(blob.key) != 32):
            raise ValueError("blob must be a SHA-256 reference from this world/connection")
        return f"/v1/blobs/{self.world._scope.world}/{blob.key.hex()}"

    async def upload(self, chunks, *, length: int, sha256: bytes) -> Blob:
        """Consume an async bytes iterator once. An interrupted upload cannot resume."""
        http = self._http()
        if (type(length) is not int or not 0 <= length <= http.client._config.max_blob_bytes
                or type(sha256) is not bytes or len(sha256) != 32):
            raise ValueError("invalid blob length or SHA-256 digest")
        blob = Blob(self.world._scope, sha256)
        async def content():
            count = 0
            digest = hashlib.sha256()
            async for chunk in chunks:
                if type(chunk) is not bytes or len(chunk) > CHUNK or len(chunk) > length - count:
                    raise ValueError("blob upload chunks must be bytes of at most 64 KiB within declared length")
                count += len(chunk)
                digest.update(chunk)
                if chunk:
                    yield chunk
            if count != length or digest.digest() != sha256:
                raise ValueError("blob upload length or integrity mismatch")
        async with http.slot():
            async with http.response("PUT", self._path(blob), 201,
                                     headers={"content-length": str(length)}, content=content()):
                pass
        return blob

    async def upload_bytes(self, data: bytes) -> Blob:
        """Convenience for bytes already in memory; use upload for incremental input."""
        if type(data) is not bytes:
            raise ValueError("expected blob bytes")
        async def chunks():
            for offset in range(0, len(data), CHUNK):
                yield data[offset:offset + CHUNK]
        return await self.upload(chunks(), length=len(data), sha256=hashlib.sha256(data).digest())

    async def read_range(self, blob: Blob, offset: int, length: int = CHUNK) -> BlobRange:
        """Read one range. A partial range cannot verify the whole content digest."""
        http = self._http()
        path = self._path(blob)
        if (type(offset) is not int or not 0 <= offset < 1 << 64
                or type(length) is not int or not 1 <= length <= CHUNK
                or offset + length > 1 << 64):
            raise ValueError("invalid blob range")
        async with http.slot():
            async with http.response("GET", path, 206,
                                     headers={"range": f"bytes={offset}-{offset + length - 1}"}) as response:
                if digest_header(response.headers) != blob.key.hex():
                    raise ProtocolError("blob digest context mismatch")
                match = re.fullmatch(r"bytes ([0-9]{1,20})-([0-9]{1,20})/([0-9]{1,20})",
                                     response.headers.get("content-range", ""))
                if match is None:
                    raise ProtocolError("invalid blob content range")
                start, end, total = map(int, match.groups())
                if (start != offset or not 0 < total <= http.client._config.max_blob_bytes
                        or not start <= end < total or end != min(offset + length, total) - 1):
                    raise ProtocolError("blob range mismatch or size limit")
                data = await http.read(response, end - start + 1)
                return BlobRange(data, offset, total)

    async def read(self, blob: Blob):
        """Iterate 64 KiB ranges. Full consumption verifies the whole SHA-256 digest."""
        http = self._http()
        path = self._path(blob)
        digest = hashlib.sha256()
        offset, total = 0, None
        while total is None or offset < total:
            try:
                result = await self.read_range(blob, offset)
            except HttpError as error:
                if offset != 0 or error.status != 416:
                    raise
                # Empty content has no valid byte range. Only a verified empty GET
                # can distinguish it from a rejected range on nonempty content.
                async with http.slot():
                    async with http.response("GET", path, 200) as response:
                        if length_header(response.headers) != 0 or digest_header(response.headers) != blob.key.hex():
                            raise ProtocolError("invalid empty blob response")
                        await http.read(response, 0)
                total = 0
                break
            if total is not None and total != result.total:
                raise ProtocolError("immutable blob length changed")
            total = result.total
            digest.update(result.data)
            offset += len(result.data)
            yield result.data
        if digest.digest() != blob.key:
            raise ProtocolError("blob integrity mismatch")
