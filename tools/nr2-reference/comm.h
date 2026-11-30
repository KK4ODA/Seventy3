#ifndef _comm_h
#define _comm_h
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <fftw3.h>
#define PORT
#define PI 3.1415926535897932
typedef double complex[2];
static inline void* malloc0(size_t n) { return calloc(1, n); }
#define _aligned_free free
#ifndef min
#define min(a,b) (((a)<(b))?(a):(b))
#define max(a,b) (((a)>(b))?(a):(b))
#endif
#define EnterCriticalSection(x) ((void)0)
#define LeaveCriticalSection(x) ((void)0)
#include "emnr.h"
struct _ch { int csDSP; int dsp_rate; };
extern struct _ch ch[];
struct _rxa { struct { EMNR p; } emnr; };
extern struct _rxa rxa[];
#endif
#define mlog10 log10
