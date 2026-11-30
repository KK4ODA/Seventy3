#ifndef _comm_h
#define _comm_h
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#define PORT
#define __declspec(x)
typedef double complex[2];
static inline void* malloc0(size_t n) { return calloc(1, n); }
#define _aligned_free free
#define EnterCriticalSection(x) ((void)0)
#define LeaveCriticalSection(x) ((void)0)
#include "anr.h"
#include "anf.h"
#endif
