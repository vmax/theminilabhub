/*
 * Differential test for the ARMv6-M core. The same file is built for the host (-DHOST) and
 * for Cortex-M0+; both runs must emit the same stream of 32-bit words. Only <stdint.h> types
 * and defined behaviour are used, so a native run is a valid reference.
 */
#include <stdint.h>

#ifdef HOST
#include <stdio.h>
#include <string.h>
static void emit(uint32_t v) { printf("%08x\n", (unsigned)v); }
#else
#define OUT   (*(volatile uint32_t *)0x40000000u)
#define EXIT  (*(volatile uint32_t *)0x40000004u)
static void emit(uint32_t v) { OUT = v; }
void *memcpy(void *d, const void *s, unsigned n) { char *a = d; const char *b = s; while (n--) *a++ = *b++; return d; }
void *memset(void *d, int c, unsigned n) { char *a = d; while (n--) *a++ = (char)c; return d; }
#endif

static uint32_t rng = 0x12345678u;
static uint32_t rnd(void) { rng = rng * 1664525u + 1013904223u; return rng ^ (rng >> 15); }

static uint32_t mix(uint32_t h, uint32_t v) { h ^= v; h *= 16777619u; return h ^ (h >> 13); }

__attribute__((noinline)) static uint32_t shifts(uint32_t a, uint32_t n)
{
  uint32_t h = 0;
  h = mix(h, a << (n & 31));
  h = mix(h, a >> (n & 31));
  h = mix(h, (uint32_t)((int32_t)a >> (n & 31)));
  h = mix(h, (a >> (n & 31)) | (a << ((32 - n) & 31)));
  return h;
}

__attribute__((noinline)) static uint32_t arith(uint32_t a, uint32_t b)
{
  uint32_t h = 0;
  uint32_t d = b | 1u;
  int32_t sa = (int32_t)a, sd = (int32_t)(b % 1000u) + 1;
  h = mix(h, a + b); h = mix(h, a - b); h = mix(h, a * b);
  h = mix(h, a / d); h = mix(h, a % d);
  h = mix(h, (uint32_t)(sa / sd)); h = mix(h, (uint32_t)(sa % sd));
  h = mix(h, a & b); h = mix(h, a | b); h = mix(h, a ^ b); h = mix(h, a & ~b); h = mix(h, ~a); h = mix(h, 0u - a);
  uint32_t m = 0;
  if (a < b) m |= 1;
  if (a <= b) m |= 2;
  if ((int32_t)a < (int32_t)b) m |= 4;
  if ((int32_t)a <= (int32_t)b) m |= 8;
  if (a == b) m |= 16;
  if ((int32_t)a > 0) m |= 32;
  if ((int32_t)(a - b) < 0) m |= 64;
  if (a > b) m |= 128;
  if ((int32_t)a >= (int32_t)b) m |= 256;
  h = mix(h, m);
  return h;
}

__attribute__((noinline)) static uint32_t wide(uint32_t a, uint32_t b, uint32_t c)
{
  uint64_t x = ((uint64_t)a << 32) | b, y = ((uint64_t)c << 20) | a;
  uint32_t h = 0;
  uint64_t r;
  r = x + y; h = mix(h, (uint32_t)r); h = mix(h, (uint32_t)(r >> 32));
  r = x - y; h = mix(h, (uint32_t)r); h = mix(h, (uint32_t)(r >> 32));
  r = (uint64_t)a * b; h = mix(h, (uint32_t)r); h = mix(h, (uint32_t)(r >> 32));
  r = (uint64_t)((int64_t)(int32_t)a * (int32_t)b); h = mix(h, (uint32_t)r); h = mix(h, (uint32_t)(r >> 32));
  r = x * y; h = mix(h, (uint32_t)r); h = mix(h, (uint32_t)(r >> 32));
  r = x << (c & 63); h = mix(h, (uint32_t)r); h = mix(h, (uint32_t)(r >> 32));
  r = x >> (c & 63); h = mix(h, (uint32_t)r); h = mix(h, (uint32_t)(r >> 32));
  r = (uint64_t)((int64_t)x >> (c & 63)); h = mix(h, (uint32_t)r); h = mix(h, (uint32_t)(r >> 32));
  r = x / (y | 1); h = mix(h, (uint32_t)r); h = mix(h, (uint32_t)(r >> 32));
  r = x % (y | 1); h = mix(h, (uint32_t)r); h = mix(h, (uint32_t)(r >> 32));
  h = mix(h, x < y); h = mix(h, (int64_t)x < (int64_t)y);
  return h;
}

static int8_t s8[64]; static uint8_t u8[64]; static int16_t s16[64]; static uint16_t u16[64]; static int32_t s32[64];
typedef struct { uint8_t a; uint16_t b; uint32_t c; int8_t d; int16_t e; uint8_t f[7]; } rec_t;

__attribute__((noinline)) static uint32_t memory(void)
{
  uint32_t h = 0;
  for (int i = 0; i < 64; i++) {
    uint32_t v = rnd();
    s8[i] = (int8_t)v; u8[i] = (uint8_t)(v >> 8); s16[i] = (int16_t)(v >> 3); u16[i] = (uint16_t)(v >> 11); s32[i] = (int32_t)v;
  }
  for (int i = 0; i < 64; i++) {
    int j = (i * 7 + 3) & 63;
    h = mix(h, (uint32_t)(s8[i] + u8[j]));
    h = mix(h, (uint32_t)(s16[j] * s8[i]));
    h = mix(h, (uint32_t)u16[i] + (uint32_t)s32[j]);
    h = mix(h, (uint32_t)(s16[i] >> 2) ^ (uint32_t)(s8[j] << 3));
  }
  rec_t r1, r2;
  for (int i = 0; i < 8; i++) {
    r1.a = (uint8_t)rnd(); r1.b = (uint16_t)rnd(); r1.c = rnd(); r1.d = (int8_t)rnd(); r1.e = (int16_t)rnd();
    for (int k = 0; k < 7; k++) r1.f[k] = (uint8_t)rnd();
    r2 = r1;
    h = mix(h, r2.a); h = mix(h, r2.b); h = mix(h, r2.c); h = mix(h, (uint32_t)r2.d); h = mix(h, (uint32_t)r2.e);
    for (int k = 0; k < 7; k++) h = mix(h, r2.f[k]);
  }
  uint8_t raw[16];
  for (int i = 0; i < 16; i++) raw[i] = (uint8_t)rnd();
  for (int i = 0; i < 12; i++) {
    uint32_t v;
    memcpy(&v, raw + i, 4);                    /* unaligned load, done bytewise by the compiler */
    h = mix(h, v);
  }
  return h;
}

__attribute__((noinline)) static uint32_t sw_dense(uint32_t x)
{
  switch (x & 15) {
    case 0: return x + 1; case 1: return x * 3; case 2: return x ^ 0x55; case 3: return x >> 3;
    case 4: return x << 5; case 5: return ~x; case 6: return x - 77; case 7: return x | 0x1000;
    case 8: return x & 0xFFF; case 9: return x * x; case 10: return x + (x >> 7); case 11: return 11;
    case 12: return x / 3; case 13: return x % 13; case 14: return x ^ (x << 1); default: return 0xDEAD;
  }
}

__attribute__((noinline)) static uint32_t sw_sparse(uint32_t x)
{
  switch (x % 1000) {
    case 3: return 1; case 17: return 2; case 99: return 3; case 250: return 4; case 251: return 5;
    case 500: return 6; case 777: return 7; case 998: return 8; default: return x % 7 + 100;
  }
}

__attribute__((noinline)) static uint32_t fib(uint32_t n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }

static uint32_t op_add(uint32_t a, uint32_t b) { return a + b; }
static uint32_t op_xor(uint32_t a, uint32_t b) { return a ^ b; }
static uint32_t op_mul(uint32_t a, uint32_t b) { return a * (b | 1); }
static uint32_t op_rot(uint32_t a, uint32_t b) { return (a << (b & 15)) | (a >> (32 - (b & 15) - 1) >> 1); }
static uint32_t (*const k_ops[4])(uint32_t, uint32_t) = {op_add, op_xor, op_mul, op_rot};

static void sort(int32_t *a, int n)
{
  for (int gap = n / 2; gap > 0; gap /= 2)
    for (int i = gap; i < n; i++) {
      int32_t t = a[i]; int j = i;
      for (; j >= gap && a[j - gap] > t; j -= gap) a[j] = a[j - gap];
      a[j] = t;
    }
}

static uint32_t crc32(const uint8_t *p, int n)
{
  uint32_t c = 0xFFFFFFFFu;
  while (n--) { c ^= *p++; for (int k = 0; k < 8; k++) c = (c >> 1) ^ (0xEDB88320u & (0u - (c & 1))); }
  return ~c;
}

__attribute__((noinline)) static uint32_t bits(uint32_t x)
{
  uint32_t h = 0;
  h = mix(h, (uint32_t)__builtin_popcount(x));
  h = mix(h, (uint32_t)__builtin_clz(x | 1));
  h = mix(h, (uint32_t)__builtin_ctz(x | 0x80000000u));
  h = mix(h, __builtin_bswap32(x));
  h = mix(h, __builtin_bswap16((uint16_t)x));
  h = mix(h, (uint32_t)(int16_t)__builtin_bswap16((uint16_t)x));
  struct { int32_t a : 5; uint32_t b : 11; int32_t c : 16; } bf;
  bf.a = (int32_t)(x & 31) - 16; bf.b = x >> 5; bf.c = (int32_t)(x >> 16) - 32768;
  h = mix(h, (uint32_t)bf.a); h = mix(h, bf.b); h = mix(h, (uint32_t)bf.c);
  return h;
}

__attribute__((noinline)) static uint32_t big_frame(uint32_t seed)
{
  volatile uint32_t buf[700];                 /* forces SUB/ADD SP with large offsets */
  for (int i = 0; i < 700; i++) buf[i] = seed + (uint32_t)i * 2654435761u;
  uint32_t h = 0;
  for (int i = 0; i < 700; i += 13) h = mix(h, buf[i]);
  return h;
}

#ifndef HOST
/* ---- exception model (target only; the host emits the expected markers) ---- */
#define SCS_ICSR   (*(volatile uint32_t *)0xE000ED04u)
#define SCS_SHPR3  (*(volatile uint32_t *)0xE000ED20u)
#define SYST_CSR   (*(volatile uint32_t *)0xE000E010u)
#define SYST_RVR   (*(volatile uint32_t *)0xE000E014u)
#define SYST_CVR   (*(volatile uint32_t *)0xE000E018u)
#define NVIC_ISER  (*(volatile uint32_t *)0xE000E100u)
#define NVIC_ISPR  (*(volatile uint32_t *)0xE000E200u)
#define NVIC_IPR1  (*(volatile uint32_t *)0xE000E404u)
static volatile uint32_t ticks, in_pendsv;
static uint32_t ipsr(void) { uint32_t r; __asm volatile("mrs %0, ipsr" : "=r"(r)); return r; }
void svc_handler(void) { emit(0x5C000000u | ipsr()); SCS_ICSR = 1u << 28; emit(0x5C0000FFu); }
void pendsv_handler(void)
{
  emit(0x9E000000u | ipsr());
  if (in_pendsv) { uint32_t t = ticks; while (ticks == t) { } emit(0x9E00AAAAu); }   /* preempted by SysTick */
}
void systick_handler(void) { ticks++; }
void irq5_handler(void) { emit(0x1A000000u | ipsr()); }
void fault_handler(void) { emit(0xFA17FA17u); EXIT = 1; for (;;) { } }
static void exceptions(void)
{
  SCS_SHPR3 = (3u << 22) | (0u << 30);        /* PendSV lowest, SysTick highest */
  __asm volatile("svc 0");                    /* SVC, then PendSV pended inside it runs after it */
  emit(0x7D000001u);
  __asm volatile("cpsid i");
  SCS_ICSR = 1u << 28;
  emit(0x7D000002u);                          /* still masked */
  __asm volatile("cpsie i");
  emit(0x7D000003u);
  SYST_RVR = 999; SYST_CVR = 0; SYST_CSR = 7;
  while (ticks < 5) { }
  emit(0x7D000004u);
  in_pendsv = 1; SCS_ICSR = 1u << 28;         /* PendSV waits for a tick: needs preemption */
  in_pendsv = 0;
  SYST_CSR = 0;
  NVIC_IPR1 = 1u << 14;                       /* IRQ5 priority 1 */
  NVIC_ISPR = 1u << 5;                        /* pended while disabled: nothing happens */
  emit(0x7D000005u);
  NVIC_ISER = 1u << 5;
  emit(0x7D000006u);
  uint32_t msp, primask, control;
  __asm volatile("mrs %0, msp" : "=r"(msp));
  __asm volatile("mrs %0, primask" : "=r"(primask));
  __asm volatile("mrs %0, control" : "=r"(control));
  emit((msp >> 16) | (primask << 8) | (control << 12));
}
void _start(void);
__attribute__((section(".vectors"), used)) void (*const g_vectors[48])(void) = {
  (void (*)(void))0x00040000u, _start, fault_handler, fault_handler,
  [11] = svc_handler, [14] = pendsv_handler, [15] = systick_handler, [16 + 5] = irq5_handler,
};
#else
static void exceptions(void)
{
  static const uint32_t expect[] = {0x5C00000Bu, 0x5C0000FFu, 0x9E00000Eu, 0x7D000001u, 0x7D000002u, 0x9E00000Eu,
                                    0x7D000003u, 0x7D000004u, 0x9E00000Eu, 0x9E00AAAAu, 0x7D000005u, 0x1A000015u,
                                    0x7D000006u, 0x00000003u};
  for (unsigned i = 0; i < sizeof expect / sizeof expect[0]; i++) emit(expect[i]);
}
#endif

int main(void)
{
  uint32_t h = 0;
  for (int i = 0; i < 300; i++) { uint32_t a = rnd(), b = rnd(); h = mix(h, arith(a, b)); }
  emit(h);
  h = 0;
  for (uint32_t n = 0; n < 40; n++) h = mix(h, shifts(rnd(), n));
  emit(h);
  static const uint32_t edge[] = {0, 1, 2, 0x7FFFFFFFu, 0x80000000u, 0x80000001u, 0xFFFFFFFEu, 0xFFFFFFFFu, 0xFFFF, 0x10000};
  h = 0;
  for (unsigned i = 0; i < 10; i++) for (unsigned j = 0; j < 10; j++) h = mix(h, arith(edge[i], edge[j]));
  emit(h);
  h = 0;
  for (int i = 0; i < 120; i++) { uint32_t a = rnd(), b = rnd(), c = rnd(); h = mix(h, wide(a, b, c)); }
  emit(h);
  emit(memory());
  h = 0;
  for (uint32_t i = 0; i < 200; i++) { h = mix(h, sw_dense(rnd())); h = mix(h, sw_sparse(i * 37)); }
  emit(h);
  emit(fib(17));
  h = 0x1234;
  for (int i = 0; i < 64; i++) h = k_ops[rnd() & 3](h, rnd());
  emit(h);
  for (int i = 0; i < 64; i++) s32[i] = (int32_t)rnd();
  sort(s32, 64);
  h = 0;
  for (int i = 0; i < 64; i++) h = mix(h, (uint32_t)s32[i]);
  emit(h);
  emit(crc32((const uint8_t *)"The quick brown fox jumps over the lazy dog", 43));
  h = 0;
  for (int i = 0; i < 100; i++) h = mix(h, bits(rnd()));
  emit(h);
  emit(big_frame(rnd()));
  exceptions();
  emit(0xE0F0E0F0u);
  return 0;
}

#ifndef HOST
void _start(void) { main(); EXIT = 0; for (;;) { } }
#endif
