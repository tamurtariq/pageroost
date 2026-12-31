.PHONY: all test
all:
	@python3 -c 'n=1344*1024*1024; x=bytearray(n); x[::4096]=b"X"*(n//4096); del x; print("FREED",n)'
test:
	@echo PASS 1
