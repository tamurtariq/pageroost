#include <stdio.h>
#include <stdlib.h>

extern unsigned calculate(unsigned);

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    unsigned value = (unsigned)strtoul(argv[1], NULL, 10);
    if (calculate(7) != 7 * 31u + value) return 1;
    printf("PASS %u\n", value);
    return 0;
}
