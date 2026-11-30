#include "comm.h" /* comm_lms.h, copied to src/comm.h for this build */
#define B 480
/* argv: anr|anf in.f32 out.f32 -- Thetis's parameters (RXA.c) */
int main(int argc, char** argv) {
    FILE* fi = fopen(argv[2], "rb"); FILE* fo = fopen(argv[3], "wb");
    double* in = calloc(2 * B, sizeof(double)); double* out = calloc(2 * B, sizeof(double));
    int anr = strcmp(argv[1], "anr") == 0;
    ANR r = anr ? create_anr(1, 0, B, in, out, ANR_DLINE_SIZE, 64, 16, 0.0001, 0.1, 120.0, 120.0, 200.0, 0.001, 6.25e-10, 1.0, 3.0) : 0;
    ANF f = anr ? 0 : create_anf(1, 0, B, in, out, ANF_DLINE_SIZE, 64, 16, 0.0001, 0.1, 1.0, 0.0, 200.0, 6.25e-12, 6.25e-10, 1.0, 3.0);
    float buf[B];
    while (fread(buf, sizeof(float), B, fi) == B) {
        for (int i = 0; i < B; i++) { in[2*i] = buf[i]; in[2*i+1] = 0.0; }
        if (anr) xanr(r, 0); else xanf(f, 0);
        for (int i = 0; i < B; i++) buf[i] = (float)out[2*i];
        fwrite(buf, sizeof(float), B, fo);
    }
    fclose(fi); fclose(fo);
    return 0;
}
