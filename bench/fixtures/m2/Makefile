# Real incremental builds in /work. No user-controlled make variables or shell.
all: check
check: main.o calc.o
	/usr/bin/ld -o check -dynamic-linker /lib64/ld-linux-x86-64.so.2 /fixture/crt1.o main.o calc.o /usr/lib/x86_64-linux-gnu/libc.so.6
main.o: /fixture/main.c
	/usr/bin/gcc -O2 -nostdinc -fno-pie -c /fixture/main.c -o main.o
calc.o: calc.c
	/usr/bin/gcc -O2 -nostdinc -fno-pie -c calc.c -o calc.o
