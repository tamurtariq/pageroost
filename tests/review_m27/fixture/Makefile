.PHONY: all test
all:
	@python3 -c 'from pathlib import Path; p=Path("counter"); p.write_text(str(1 + (int(p.read_text()) if p.exists() else 0)))'
test:
	@python3 -c 'from pathlib import Path; print("PASS", Path("counter").read_text())'
