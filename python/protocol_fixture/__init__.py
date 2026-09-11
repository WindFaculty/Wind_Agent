"""Protocol fixture package (G01). Tooling only - no production intelligence."""

from .worker import PROTOCOL_VERSION, WORKER_NAME, handle_message, run

__all__ = ["PROTOCOL_VERSION", "WORKER_NAME", "handle_message", "run"]
