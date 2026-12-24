"""Mẫu Python tiếng Việt."""
from pathlib import Path


class Store:
    """Kho lưu trữ."""

    root: Path

    def load(self, path: Path) -> str:
        text = path.read_text()
        return text.strip()


def build_store(root: Path) -> Store:
    store = Store()
    store.root = root
    return store
