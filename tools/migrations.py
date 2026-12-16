"""Run the migration checker shipped by this checkout of whit-sqlite."""

from pathlib import Path
import runpy

CHECKER = Path(__file__).resolve().parents[1] / "crates/whit-sqlite/tools/migrations.py"

if __name__ == "__main__":
    runpy.run_path(str(CHECKER), run_name="__main__")
