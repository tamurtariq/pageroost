extern int printf(const char *, ...);
extern unsigned long strtoul(const char *, char **, int);
extern unsigned calculate(unsigned);
int main(int argc, char **argv) {
    if (argc != 2) return 2;
    unsigned version = (unsigned)strtoul(argv[1], 0, 10);
    for (unsigned i = 0; i < 1000000; ++i) {
        if (calculate(i) != i * 31u + version) return 1;
    }
    printf("PASS %u\n", version);
    return 0;
}
