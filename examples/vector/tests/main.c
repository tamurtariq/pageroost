#include <stdio.h>
#include "vector.h"

int main(void) {
    if (length(3, 4) != 5 || length(0, 0) != 0) {
        fputs("FAIL vector length\n", stderr);
        return 1;
    }
    puts("PASS vector length");
    return 0;
}
