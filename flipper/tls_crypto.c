#include "behead_core.h"

#include <furi_hal_random.h>
#include <mbedtls/bignum.h>
#include <mbedtls/ecdsa.h>
#include <mbedtls/ecp.h>
#include <string.h>

/* PKCS#1 v1.5 DigestInfo prefix for SHA-256 (19 bytes) */
static const uint8_t SHA256_DIGEST_INFO[19] = {
    0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01,
    0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20,
};

static int mbedtls_rng_cb(void* ctx, unsigned char* out, size_t len) {
    (void)ctx;
    furi_hal_random_fill_buf(out, len);
    return 0;
}

static int32_t fz_random(void* ctx, uint8_t* out, size_t len) {
    (void)ctx;
    furi_hal_random_fill_buf(out, len);
    return 0;
}

static int32_t fz_ecdhe_p256_gen(void* ctx, uint8_t* priv32, uint8_t* pub65) {
    (void)ctx;
    mbedtls_ecp_group grp;
    mbedtls_mpi d;
    mbedtls_ecp_point q;
    mbedtls_ecp_group_init(&grp);
    mbedtls_mpi_init(&d);
    mbedtls_ecp_point_init(&q);

    size_t olen = 0;
    int rc = mbedtls_ecp_group_load(&grp, MBEDTLS_ECP_DP_SECP256R1);
    if(rc == 0) rc = mbedtls_ecp_gen_keypair(&grp, &d, &q, mbedtls_rng_cb, NULL);
    if(rc == 0) rc = mbedtls_mpi_write_binary(&d, priv32, 32);
    if(rc == 0) {
        rc = mbedtls_ecp_point_write_binary(
            &grp, &q, MBEDTLS_ECP_PF_UNCOMPRESSED, &olen, pub65, 65);
    }
    if(rc == 0 && olen != 65) rc = -1;

    mbedtls_ecp_point_free(&q);
    mbedtls_mpi_free(&d);
    mbedtls_ecp_group_free(&grp);
    return rc == 0 ? 0 : -1;
}

static int32_t fz_ecdhe_p256_shared(
    void* ctx,
    const uint8_t* priv32,
    const uint8_t* peer_pub65,
    uint8_t* shared32) {
    (void)ctx;
    mbedtls_ecp_group grp;
    mbedtls_mpi d;
    mbedtls_ecp_point peer, res;
    mbedtls_ecp_group_init(&grp);
    mbedtls_mpi_init(&d);
    mbedtls_ecp_point_init(&peer);
    mbedtls_ecp_point_init(&res);

    int rc = mbedtls_ecp_group_load(&grp, MBEDTLS_ECP_DP_SECP256R1);
    if(rc == 0) rc = mbedtls_mpi_read_binary(&d, priv32, 32);
    if(rc == 0) rc = mbedtls_ecp_point_read_binary(&grp, &peer, peer_pub65, 65);
    if(rc == 0) rc = mbedtls_ecp_mul(&grp, &res, &d, &peer, mbedtls_rng_cb, NULL);
    if(rc == 0) rc = mbedtls_mpi_write_binary(&res.MBEDTLS_PRIVATE(X), shared32, 32);

    mbedtls_ecp_point_free(&res);
    mbedtls_ecp_point_free(&peer);
    mbedtls_mpi_free(&d);
    mbedtls_ecp_group_free(&grp);
    return rc == 0 ? 0 : -1;
}

static size_t der_write_uint(uint8_t* dst, const uint8_t* val, size_t len) {
    while(len > 1 && val[0] == 0) {
        val++;
        len--;
    }
    bool pad = (val[0] & 0x80) != 0;
    size_t body = len + (pad ? 1 : 0);
    dst[0] = 0x02;
    dst[1] = (uint8_t)body;
    size_t pos = 2;
    if(pad) dst[pos++] = 0x00;
    memcpy(dst + pos, val, len);
    return pos + len;
}

static int32_t sign_ecdsa_p256(
    const uint8_t* scalar32,
    size_t key_len,
    const uint8_t* hash32,
    uint8_t* sig_out,
    size_t* sig_len) {
    if(key_len != 32 || *sig_len < 72) return -1;
    mbedtls_ecp_group grp;
    mbedtls_mpi d, r, s;
    mbedtls_ecp_group_init(&grp);
    mbedtls_mpi_init(&d);
    mbedtls_mpi_init(&r);
    mbedtls_mpi_init(&s);

    uint8_t rb[32], sb[32], body[72];
    int rc = mbedtls_ecp_group_load(&grp, MBEDTLS_ECP_DP_SECP256R1);
    if(rc == 0) rc = mbedtls_mpi_read_binary(&d, scalar32, 32);
    if(rc == 0) rc = mbedtls_ecdsa_sign(&grp, &r, &s, &d, hash32, 32, mbedtls_rng_cb, NULL);
    if(rc == 0) rc = mbedtls_mpi_write_binary(&r, rb, 32);
    if(rc == 0) rc = mbedtls_mpi_write_binary(&s, sb, 32);
    if(rc == 0) {
        size_t n1 = der_write_uint(body, rb, 32);
        size_t n2 = der_write_uint(body + n1, sb, 32);
        sig_out[0] = 0x30;
        sig_out[1] = (uint8_t)(n1 + n2);
        memcpy(sig_out + 2, body, n1 + n2);
        *sig_len = 2 + n1 + n2;
    }

    mbedtls_mpi_free(&s);
    mbedtls_mpi_free(&r);
    mbedtls_mpi_free(&d);
    mbedtls_ecp_group_free(&grp);
    return rc == 0 ? 0 : -1;
}

static bool der_next(
    const uint8_t** p,
    const uint8_t* end,
    uint8_t* tag,
    const uint8_t** val,
    size_t* len) {
    if(*p + 2 > end) return false;
    *tag = *(*p)++;
    uint8_t b = *(*p)++;
    size_t l = 0;
    if(b < 0x80) {
        l = b;
    } else {
        size_t cnt = b & 0x7f;
        if(cnt == 0 || cnt > 4 || *p + cnt > end) return false;
        for(size_t i = 0; i < cnt; i++) l = (l << 8) | *(*p)++;
    }
    if(*p + l > end) return false;
    *val = *p;
    *len = l;
    *p += l;
    return true;
}

static bool read_der_mpi(const uint8_t** p, const uint8_t* end, mbedtls_mpi* out) {
    uint8_t tag = 0;
    const uint8_t* val = NULL;
    size_t len = 0;
    if(!der_next(p, end, &tag, &val, &len) || tag != 0x02) return false;
    return mbedtls_mpi_read_binary(out, val, len) == 0;
}

static int32_t sign_rsa_pkcs1_sha256(
    const uint8_t* pkcs1_der,
    size_t key_len,
    const uint8_t* hash32,
    uint8_t* sig_out,
    size_t* sig_len) {
    const uint8_t* p = pkcs1_der;
    const uint8_t* end = pkcs1_der + key_len;
    uint8_t tag = 0;
    const uint8_t* body = NULL;
    size_t body_len = 0;
    if(!der_next(&p, end, &tag, &body, &body_len) || tag != 0x30) return -1;

    const uint8_t* q = body;
    const uint8_t* qend = body + body_len;
    mbedtls_mpi m[14];
    for(size_t i = 0; i < 14; i++) mbedtls_mpi_init(&m[i]);
    // 0:ver 1:n 2:e 3:d 4:p 5:q 6:dp 7:dq 8:qinv 9:em 10:m1 11:m2 12:h 13:sig
    int rc = -1;
    bool ok = true;
    for(size_t i = 0; i < 4 && ok; i++) ok = read_der_mpi(&q, qend, &m[i]);
    bool has_crt = ok;
    for(size_t i = 4; i < 9 && has_crt; i++) has_crt = read_der_mpi(&q, qend, &m[i]);

    size_t k = mbedtls_mpi_size(&m[1]);
    if(ok && k >= 64 && k <= *sig_len && k <= 512) {
        uint8_t em_buf[512];
        size_t t_len = sizeof(SHA256_DIGEST_INFO) + 32;
        size_t ps_len = k - t_len - 3;
        em_buf[0] = 0x00;
        em_buf[1] = 0x01;
        memset(em_buf + 2, 0xff, ps_len);
        em_buf[2 + ps_len] = 0x00;
        memcpy(em_buf + 3 + ps_len, SHA256_DIGEST_INFO, sizeof(SHA256_DIGEST_INFO));
        memcpy(em_buf + 3 + ps_len + sizeof(SHA256_DIGEST_INFO), hash32, 32);

        rc = mbedtls_mpi_read_binary(&m[9], em_buf, k);
        if(rc == 0 && has_crt) {
            /* CRT signing: 4x faster than full modular exponentiation */
            if(rc == 0) rc = mbedtls_mpi_mod_mpi(&m[10], &m[9], &m[4]);
            if(rc == 0) rc = mbedtls_mpi_exp_mod(&m[10], &m[10], &m[6], &m[4], NULL);
            if(rc == 0) rc = mbedtls_mpi_mod_mpi(&m[11], &m[9], &m[5]);
            if(rc == 0) rc = mbedtls_mpi_exp_mod(&m[11], &m[11], &m[7], &m[5], NULL);
            if(rc == 0) rc = mbedtls_mpi_sub_mpi(&m[12], &m[10], &m[11]);
            if(rc == 0) rc = mbedtls_mpi_mul_mpi(&m[12], &m[12], &m[8]);
            if(rc == 0) rc = mbedtls_mpi_mod_mpi(&m[12], &m[12], &m[4]);
            if(rc == 0) rc = mbedtls_mpi_mul_mpi(&m[13], &m[12], &m[5]);
            if(rc == 0) rc = mbedtls_mpi_add_mpi(&m[13], &m[13], &m[11]);
            if(rc == 0) rc = mbedtls_mpi_mod_mpi(&m[13], &m[13], &m[1]);
        } else if(rc == 0) {
            rc = mbedtls_mpi_exp_mod(&m[13], &m[9], &m[3], &m[1], NULL);
        }
        if(rc == 0) rc = mbedtls_mpi_write_binary(&m[13], sig_out, k);
        if(rc == 0) *sig_len = k;
    }

    for(size_t i = 0; i < 14; i++) mbedtls_mpi_free(&m[i]);
    return rc == 0 ? 0 : -1;
}

static int32_t fz_sign_sha256(
    void* ctx,
    uint8_t key_kind,
    const uint8_t* key_der,
    size_t key_len,
    const uint8_t* hash32,
    uint8_t* sig_out,
    size_t* sig_len) {
    (void)ctx;
    if(key_kind == BEHEAD_KEY_ECDSA_P256) {
        return sign_ecdsa_p256(key_der, key_len, hash32, sig_out, sig_len);
    }
    if(key_kind == BEHEAD_KEY_RSA) {
        return sign_rsa_pkcs1_sha256(key_der, key_len, hash32, sig_out, sig_len);
    }
    return -1;
}

/* Constant-time conditional copy referenced by Flipper SDK's libmbedtls.a
 * (mbedtls_mpi_core_montmul). src2 may be NULL, meaning keep dest unchanged. */
__attribute__((weak)) void mbedtls_ct_memcpy_if(
    uint32_t condition,
    unsigned char* dest,
    const unsigned char* src1,
    const unsigned char* src2,
    size_t len) {
    uint8_t mask = (uint8_t)(condition ? 0xff : 0x00);
    uint8_t nmask = (uint8_t)~mask;
    for(size_t i = 0; i < len; i++) {
        uint8_t b1 = src1[i];
        uint8_t b2 = src2 ? src2[i] : dest[i];
        dest[i] = (uint8_t)((b1 & mask) | (b2 & nmask));
    }
}

/* Stub unwind personality routine so prebuilt Rust core never pulls in libgcc's unwinder. */
__attribute__((weak)) void __aeabi_unwind_cpp_pr0(void);
__attribute__((weak)) void __aeabi_unwind_cpp_pr0(void) {
}

/* Forward Rust's ARM EABI memory intrinsics directly to Flipper firmware Flash
 * libc so compiler_builtins' large copies are omitted from .fap SRAM. */
void __behead_fw_memcpy(void* d, const void* s, size_t n);
void __behead_fw_memcpy(void* d, const void* s, size_t n) {
    memcpy(d, s, n);
}

void __behead_fw_memmove(void* d, const void* s, size_t n);
void __behead_fw_memmove(void* d, const void* s, size_t n) {
    memmove(d, s, n);
}

void __behead_fw_memset(void* d, size_t n, int c);
void __behead_fw_memset(void* d, size_t n, int c) {
    memset(d, c, n);
}

void __behead_fw_memclr(void* d, size_t n);
void __behead_fw_memclr(void* d, size_t n) {
    memset(d, 0, n);
}

void fz_crypto_ops_init(FzCryptoOps* ops) {
    ops->ctx = NULL;
    ops->random = fz_random;
    ops->ecdhe_p256_gen = fz_ecdhe_p256_gen;
    ops->ecdhe_p256_shared = fz_ecdhe_p256_shared;
    ops->sign_sha256 = fz_sign_sha256;
    ops->tx_write = NULL;
}
