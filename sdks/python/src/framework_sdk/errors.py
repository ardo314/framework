"""Local boundary failures and correlated runtime errors."""


class FrameworkError(Exception):
    """Base SDK error."""


class ProtocolError(FrameworkError):
    """Malformed, unsupported or oversized protocol data."""


class ValueError(FrameworkError):
    """A value, schema or handle does not match its exact context."""


class ClosedError(FrameworkError):
    """The connection ended; requests are never replayed."""


class BusyError(FrameworkError):
    """The bounded pending-request capacity is exhausted."""


class RemoteError(FrameworkError):
    def __init__(self, code: str, message: str):
        self.code = code
        self.message = message
        super().__init__(f"{code}: {message}")


class HttpError(FrameworkError):
    """HTTP rejection or transport failure; no automatic retry is performed."""

    def __init__(self, status: int, message: str):
        self.status = status  # Zero means no authoritative HTTP response.
        super().__init__(message)


class SubscriptionEnded(FrameworkError):
    """Continuity was lost. State needs a fresh snapshot; events cannot be replayed."""

    def __init__(self, code: str, cause: str):
        self.code, self.cause = code, cause
        super().__init__(f"{code}: {cause}")


class StreamError(FrameworkError):
    """An invocation channel ended, failed, or lost continuity."""

    def __init__(self, reason: str):
        self.reason = reason
        super().__init__(reason)
