.PHONY: all test
all:
	@printf '%s\n' 42 > result.txt
test:
	@test "$$(cat result.txt)" = 42
	@echo PASS shell
