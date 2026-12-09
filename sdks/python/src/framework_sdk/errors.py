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
