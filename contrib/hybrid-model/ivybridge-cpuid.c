/* Workload-independent sanity check for QEMU's emulated Ivy Bridge CPU.
 * Optional arithmetic controls exercise only registers; no input or files. */
#include <cpuid.h>
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv) {
    unsigned a, b, c, d, lo = 0, hi = 0, leaf7_b = 0;
    __cpuid(1, a, b, c, d);
    if (__get_cpuid_max(0, NULL) >= 7) {
        unsigned aa, cc, dd;
        __cpuid_count(7, 0, aa, leaf7_b, cc, dd);
    }
    if (c & (1u << 27)) {
        __asm__ volatile ("xgetbv" : "=a"(lo), "=d"(hi) : "c"(0));
    }
    if (argc == 2) {
        if (!strcmp(argv[1], "avx")) {
            __asm__ volatile ("vxorps %ymm0, %ymm0, %ymm0");
        } else if (!strcmp(argv[1], "avx2")) {
            __asm__ volatile ("vpxor %ymm0, %ymm0, %ymm0");
        } else if (!strcmp(argv[1], "bmi2")) {
            __asm__ volatile ("pdep %eax, %eax, %eax");
        } else if (!strcmp(argv[1], "fma")) {
            __asm__ volatile ("vfmadd132ps %ymm0, %ymm0, %ymm0");
        } else return 2;
        return 0;
    }
    printf("CPUID leaf1_eax=%08x AVX=%u F16C=%u SSE4.2=%u POPCNT=%u "
           "AVX2=%u BMI1=%u BMI2=%u FMA3=%u XCR0=%x:%x\n",
           a, c >> 28 & 1, c >> 29 & 1, c >> 20 & 1,
           c >> 23 & 1, leaf7_b >> 5 & 1, leaf7_b >> 3 & 1,
           leaf7_b >> 8 & 1, c >> 12 & 1, hi, lo);
    return ((c & ((1u << 20) | (1u << 23) | (1u << 28))) !=
            ((1u << 20) | (1u << 23) | (1u << 28))) ||
           (c & (1u << 12)) || (leaf7_b & ((1u << 5) | (1u << 8) | (1u << 3))) ||
           (lo & 6) != 6;
}
