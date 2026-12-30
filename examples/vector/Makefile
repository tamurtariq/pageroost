CC = cc
CFLAGS = -std=c17 -O2 -Wall -Wextra -Iinclude

.PHONY: all test clean
all: build/vector-test

build/vector-test: src/vector.c tests/main.c include/vector.h
	mkdir -p build
	$(CC) $(CFLAGS) src/vector.c tests/main.c -lm -o $@

test: build/vector-test
	./build/vector-test

clean:
	rm -rf build
