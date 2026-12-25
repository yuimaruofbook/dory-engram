// Small C ABI around the Dory2-capable llama.cpp fork. The Python side owns
// token sampling so Engramer logit corrections can be applied between steps.
#include "llama.h"

#include <cstdint>
#include <cstring>
#include <string>

namespace {
thread_local std::string g_error;

struct DEHandle {
    llama_model * model;
    llama_context * ctx;
    const llama_vocab * vocab;
    int32_t pos;
};

int32_t fail(const std::string & msg) {
    g_error = msg;
    return -1;
}
}  // namespace

extern "C" {

__declspec(dllexport) const char * de_last_error(void) {
    return g_error.c_str();
}

__declspec(dllexport) void de_backend_init(void) {
    llama_backend_init();
}

// n_gpu_layers < 0 offloads everything. Returns NULL on failure; see de_last_error().
__declspec(dllexport) void * de_load(const char * path, int32_t n_ctx, int32_t num_loops,
                                     int32_t n_gpu_layers, int32_t n_threads) {
    llama_model_kv_override overrides[3] = {};
    std::strncpy(overrides[0].key, "dory2.num_loops", sizeof(overrides[0].key) - 1);
    overrides[0].tag = LLAMA_KV_OVERRIDE_TYPE_INT;
    overrides[0].val_i64 = num_loops;
    std::strncpy(overrides[1].key, "dory2.recurrent_kv_cache_mode", sizeof(overrides[1].key) - 1);
    overrides[1].tag = LLAMA_KV_OVERRIDE_TYPE_STR;
    std::strncpy(overrides[1].val_str, "per_loop", sizeof(overrides[1].val_str) - 1);
    // overrides[2] stays zeroed: an empty key terminates the list.

    llama_model_params mp = llama_model_default_params();
    mp.n_gpu_layers = n_gpu_layers;
    mp.kv_overrides = overrides;

    llama_model * model = llama_model_load_from_file(path, mp);
    if (!model) {
        fail("failed to load model (see logs above)");
        return nullptr;
    }

    llama_context_params cp = llama_context_default_params();
    cp.n_ctx = (uint32_t) n_ctx;
    cp.n_batch = (uint32_t) n_ctx;
    cp.n_threads = n_threads;
    cp.n_threads_batch = n_threads;
    llama_context * ctx = llama_init_from_model(model, cp);
    if (!ctx) {
        llama_model_free(model);
        fail("failed to create context");
        return nullptr;
    }
    return new DEHandle{model, ctx, llama_model_get_vocab(model), 0};
}

__declspec(dllexport) void de_free(void * handle) {
    auto * h = static_cast<DEHandle *>(handle);
    if (!h) return;
    llama_free(h->ctx);
    llama_model_free(h->model);
    delete h;
}

__declspec(dllexport) int32_t de_n_vocab(void * handle) {
    return llama_vocab_n_tokens(static_cast<DEHandle *>(handle)->vocab);
}

// Writes at most cap tokens; returns the token count or -1 on failure.
__declspec(dllexport) int32_t de_tokenize(void * handle, const char * text, int32_t text_len,
                                          int32_t add_special, int32_t parse_special,
                                          int32_t * out, int32_t cap) {
    auto * h = static_cast<DEHandle *>(handle);
    int32_t n = llama_tokenize(h->vocab, text, text_len, out, cap, add_special != 0, parse_special != 0);
    if (n < 0) return fail("tokenization failed (output buffer too small or invalid text)");
    return n;
}

// Evaluates tokens at positions pos..pos+n-1 and returns logits for the last
// token (n_vocab floats), valid until the next de_decode/de_free on this handle.
__declspec(dllexport) const float * de_decode(void * handle, const int32_t * tokens, int32_t n_tokens) {
    auto * h = static_cast<DEHandle *>(handle);
    if (n_tokens <= 0) {
        fail("empty batch");
        return nullptr;
    }
    llama_batch batch = llama_batch_init(n_tokens, 0, 1);
    for (int32_t i = 0; i < n_tokens; ++i) {
        batch.token[i] = (llama_token) tokens[i];
        batch.pos[i] = h->pos + i;
        batch.n_seq_id[i] = 1;
        batch.seq_id[i][0] = 0;
        batch.logits[i] = (i == n_tokens - 1) ? 1 : 0;
    }
    batch.n_tokens = n_tokens;
    int32_t rc = llama_decode(h->ctx, batch);
    llama_batch_free(batch);
    if (rc != 0) {
        fail("llama_decode failed (code " + std::to_string(rc) + ")");
        return nullptr;
    }
    h->pos += n_tokens;
    return llama_get_logits_ith(h->ctx, n_tokens - 1);
}

__declspec(dllexport) void de_reset(void * handle) {
    auto * h = static_cast<DEHandle *>(handle);
    llama_memory_clear(llama_get_memory(h->ctx), true);
    h->pos = 0;
}

// Raw token bytes (special tokens render as empty). Returns byte count or -1.
__declspec(dllexport) int32_t de_piece(void * handle, int32_t token, char * buf, int32_t cap) {
    auto * h = static_cast<DEHandle *>(handle);
    int32_t n = llama_token_to_piece(h->vocab, (llama_token) token, buf, cap, 0, false);
    if (n < 0) return fail("token piece does not fit the buffer");
    return n;
}

__declspec(dllexport) int32_t de_is_eog(void * handle, int32_t token) {
    auto * h = static_cast<DEHandle *>(handle);
    return llama_vocab_is_eog(h->vocab, (llama_token) token) ? 1 : 0;
}

}  // extern "C"
