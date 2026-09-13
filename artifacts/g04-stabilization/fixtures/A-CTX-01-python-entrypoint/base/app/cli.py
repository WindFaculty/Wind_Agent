"""Production entry point: `python -m app.cli <numbers...>`."""

import sys

from app.service import summarize


def main(argv=None):
    args = argv if argv is not None else sys.argv[1:]
    values = [int(value) for value in args]
    summary = summarize(values)
    print(f"count={summary['count']} sum={summary['sum']} mean={summary['mean']}")


if __name__ == "__main__":
    main()
