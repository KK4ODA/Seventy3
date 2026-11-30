#include "comm.h"
/* Block size: a power of two dividing 1024, as in Thetis (see emnr.rs). */
#define B 256
struct _ch ch[1];
struct _rxa rxa[1];
/* argv: gain_method npe_method ae_run in.f32 out.f32 */
int main(int argc, char** argv) {
    int gm = atoi(argv[1]), npe = atoi(argv[2]), ae = atoi(argv[3]);
    FILE* fi = fopen(argv[4], "rb"); FILE* fo = fopen(argv[5], "wb");
    double* in = calloc(2 * B, sizeof(double)); double* out = calloc(2 * B, sizeof(double));
    EMNR a = create_emnr(1, 0, B, in, out, 4096, 4, 48000, 0, 1.0, gm, npe, ae);
    float buf[B];
    while (fread(buf, sizeof(float), B, fi) == B) {
        for (int i = 0; i < B; i++) { in[2*i] = buf[i]; in[2*i+1] = 0.0; }
        xemnr(a, 0);
        for (int i = 0; i < B; i++) buf[i] = (float)out[2*i];
        fwrite(buf, sizeof(float), B, fo);
    }
    fclose(fi); fclose(fo);
    return 0;
}
