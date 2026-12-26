// From larp-mod-loader v1.1.0 (https://github.com/Koscheiles/larp-mod-loader, mods/xstore-durables), changed by
// VI Tools in install_xstore_hook only: it looks into larp_runtime.dll first.
//
// MIT License
//
// Copyright (c) 2026 Koscheiles
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

// Strictly opt-in XStore durable compatibility plugin for the LARP compatibility layer.
//
// In LARP's offline XStore HLE stub (crates/larp-hle/src/modules/xstore.rs),
// license_for_durables_async() unconditionally returns an invalid handle because
// the runtime operates offline with no Microsoft Store connection.
//
// This plugin does NOT hardcode any Store IDs and does nothing unless the user
// explicitly configures Store IDs in mods.conf ([durables]), legacy durables.txt,
// or LARP_DURABLES.

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <stdio.h>
#include <stdarg.h>

static wchar_t g_log_path[MAX_PATH] = { 0 };

static int build_path_in_dir(wchar_t* out, size_t out_cap, const wchar_t* dir, size_t dir_len, const wchar_t* filename) {
    size_t fn_len = wcslen(filename) + 1; /* include NUL terminator */
    if (dir_len + fn_len > out_cap) return 0;
    memcpy(out, dir, dir_len * sizeof(wchar_t));
    memcpy(out + dir_len, filename, fn_len * sizeof(wchar_t));
    return 1;
}

static void init_log_path(HMODULE self_mod) {
    wchar_t mod_path[MAX_PATH];
    DWORD len = GetModuleFileNameW(self_mod, mod_path, MAX_PATH);
    if (len == 0 || len >= MAX_PATH) return;
    wchar_t* slash = wcsrchr(mod_path, L'\\');
    if (!slash) return;
    size_t dir_len = (size_t)(slash - mod_path + 1);
    if (!build_path_in_dir(g_log_path, MAX_PATH, mod_path, dir_len, L"xstore-durables.log")) return;
    // Truncate on each launch
    HANDLE f = CreateFileW(g_log_path, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f != INVALID_HANDLE_VALUE) CloseHandle(f);
}

static void log_line(const char* fmt, ...) {
    if (!g_log_path[0]) return;
    char buf[512];
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(buf, sizeof(buf) - 2, fmt, ap);
    va_end(ap);
    if (n <= 0) return;
    if ((size_t)n > sizeof(buf) - 3) n = (int)(sizeof(buf) - 3);
    buf[n++] = '\r';
    buf[n++] = '\n';
    HANDLE f = CreateFileW(g_log_path, FILE_APPEND_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f != INVALID_HANDLE_VALUE) {
        DWORD written = 0;
        WriteFile(f, buf, (DWORD)n, &written, NULL);
        CloseHandle(f);
    }
}

typedef int32_t (__stdcall *fn_license_for_package_async)(void* self, void* ctx, const char* pkg, void* block);
typedef int32_t (__stdcall *fn_license_for_durables_async)(void* self, void* ctx, const char* store_id, void* block);
typedef int32_t (__stdcall *fn_game_license_async)(void* self, void* ctx, void* block);
typedef int32_t (__stdcall *fn_game_license_result)(void* self, void* block, void* out);
typedef int32_t (__stdcall *fn_package_identifier)(void* self, const char* store_id, size_t size, uint8_t* buf);

typedef struct {
    void*     queue;
    void*     context;
    void*     callback;
    uintptr_t internal[4];
} XAsyncBlock;

static fn_license_for_package_async  g_orig_license_for_package  = NULL;
static fn_license_for_durables_async g_orig_license_for_durables = NULL;
static fn_game_license_async         g_orig_game_license_async   = NULL;
static fn_game_license_result        g_orig_game_license_result  = NULL;
static fn_package_identifier         g_orig_package_identifier   = NULL;

static INIT_ONCE g_pkg_once = INIT_ONCE_STATIC_INIT;
static char      g_pkg_id[256] = { 0 };
static int       g_pkg_id_ok = 0;

#define MAX_DURABLES 64
#define MAX_ID_LEN   32

static char g_durables[MAX_DURABLES][MAX_ID_LEN];
static int  g_durable_count = 0;
static int  g_allow_all_durables = 0;

static char ascii_upper(char c) {
    return (c >= 'a' && c <= 'z') ? (char)(c - ('a' - 'A')) : c;
}

static int ascii_eq_ci(const char* a, const char* b) {
    while (*a && *b) {
        if (ascii_upper(*a) != ascii_upper(*b)) return 0;
        ++a; ++b;
    }
    return *a == '\0' && *b == '\0';
}

static void add_durable_id(const char* s, size_t len) {
    while (len > 0 && (s[0] == ' ' || s[0] == '\t' || s[0] == '\r' || s[0] == '\n')) { ++s; --len; }
    while (len > 0 && (s[len - 1] == ' ' || s[len - 1] == '\t' || s[len - 1] == '\r' || s[len - 1] == '\n')) { --len; }
    if (len == 0) return;
    if (len == 1 && s[0] == '*') {
        g_allow_all_durables = 1;
        return;
    }
    if (len >= MAX_ID_LEN || g_durable_count >= MAX_DURABLES) return;
    char buf[MAX_ID_LEN];
    for (size_t i = 0; i < len; ++i) buf[i] = ascii_upper(s[i]);
    buf[len] = '\0';
    for (int i = 0; i < g_durable_count; ++i) {
        if (ascii_eq_ci(g_durables[i], buf)) return;
    }
    memcpy(g_durables[g_durable_count], buf, len + 1);
    g_durable_count++;
}

#define MAX_CONFIG_SZ (1024u * 1024u)

/* Reads an entire file into a HeapAlloc buffer (up to MAX_CONFIG_SZ).
 * Returns 1 on read (buf non-NULL if size > 0), 0 if missing, -1 on error/oversize. */
static int read_entire_file(const wchar_t* path, char** out_buf, size_t* out_len) {
    *out_buf = NULL;
    *out_len = 0;
    HANDLE f = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (f == INVALID_HANDLE_VALUE) return 0;

    LARGE_INTEGER fsz;
    if (!GetFileSizeEx(f, &fsz) || fsz.QuadPart < 0) {
        CloseHandle(f);
        log_line("[xstore-durables] config file size query failed; skipping");
        return -1;
    }
    if (fsz.QuadPart == 0) {
        CloseHandle(f);
        return 1;
    }
    if ((uint64_t)fsz.QuadPart > (uint64_t)MAX_CONFIG_SZ) {
        CloseHandle(f);
        log_line("[xstore-durables] config file exceeds %u bytes; refusing truncated read", MAX_CONFIG_SZ);
        return -1;
    }

    size_t sz = (size_t)fsz.QuadPart;
    char* buf = (char*)HeapAlloc(GetProcessHeap(), 0, sz + 1);
    if (!buf) {
        CloseHandle(f);
        return -1;
    }

    size_t total = 0;
    while (total < sz) {
        DWORD chunk = (DWORD)((sz - total > 65536) ? 65536 : (sz - total));
        DWORD rd = 0;
        if (!ReadFile(f, buf + total, chunk, &rd, NULL)) {
            HeapFree(GetProcessHeap(), 0, buf);
            CloseHandle(f);
            return -1;
        }
        if (rd == 0) break;
        total += rd;
    }
    char extra = 0;
    DWORD extra_rd = 0;
    if (ReadFile(f, &extra, 1, &extra_rd, NULL) && extra_rd > 0) {
        HeapFree(GetProcessHeap(), 0, buf);
        CloseHandle(f);
        log_line("[xstore-durables] config file grew during read; refusing truncated parse");
        return -1;
    }
    CloseHandle(f);
    buf[total] = '\0';
    *out_buf = buf;
    *out_len = total;
    return 1;
}

static void load_durables_from_file(const wchar_t* path) {
    char* buf = NULL;
    size_t rd = 0;
    if (read_entire_file(path, &buf, &rd) != 1 || !buf) return;

    const char* p = buf;
    const char* all_end = buf + rd;
    // Strip UTF-8 BOM if saved by Notepad/editors
    if (rd >= 3 && (unsigned char)p[0] == 0xEF && (unsigned char)p[1] == 0xBB && (unsigned char)p[2] == 0xBF) {
        p += 3;
    }
    while (p < all_end) {
        const char* line = p;
        while (p < all_end && *p != '\n' && *p != '\r' && *p != '\0') ++p;
        const char* end = p;
        while (p < all_end && (*p == '\n' || *p == '\r' || *p == '\0')) ++p;
        for (const char* c = line; c < end; ++c) {
            if (*c == '#' || *c == ';') { end = c; break; }
        }
        // Split on commas or whitespace so both one-per-line and comma-separated work
        const char* cur = line;
        while (cur < end) {
            while (cur < end && (*cur == ' ' || *cur == '\t' || *cur == ',')) ++cur;
            const char* tok = cur;
            while (cur < end && *cur != ' ' && *cur != '\t' && *cur != ',') ++cur;
            if (cur > tok) add_durable_id(tok, (size_t)(cur - tok));
        }
    }
    HeapFree(GetProcessHeap(), 0, buf);
}

/* Reads `mods.conf`'s `[durables]` section; returns 1 if the file exists and was opened. */
static int load_mods_conf_file(const wchar_t* path) {
    char* buf = NULL;
    size_t rd = 0;
    int r = read_entire_file(path, &buf, &rd);
    if (r == 0) return 0;
    if (r < 0 || !buf) return 1;

    const char* p = buf;
    const char* all_end = buf + rd;
    if (rd >= 3 && (unsigned char)p[0] == 0xEF && (unsigned char)p[1] == 0xBB && (unsigned char)p[2] == 0xBF) p += 3;
    int in_durables = 0;
    while (p < all_end) {
        const char* line = p;
        while (p < all_end && *p != '\n' && *p != '\r' && *p != '\0') ++p;
        const char* end = p;
        while (p < all_end && (*p == '\n' || *p == '\r' || *p == '\0')) ++p;
        for (const char* c = line; c < end; ++c) { if (*c == '#' || *c == ';') { end = c; break; } }
        while (line < end && (line[0] == ' ' || line[0] == '\t')) ++line;
        while (end > line && (end[-1] == ' ' || end[-1] == '\t')) --end;
        if (line == end) continue;
        if (line[0] == '[') {
            in_durables = ((size_t)(end - line) == 10 && _strnicmp(line, "[durables]", 10) == 0) ? 1 : 0;
            continue;
        }
        if (!in_durables) continue;
        const char* cur = line;
        while (cur < end) {
            while (cur < end && (*cur == ' ' || *cur == '\t' || *cur == ',')) ++cur;
            const char* tok = cur;
            while (cur < end && *cur != ' ' && *cur != '\t' && *cur != ',') ++cur;
            if (cur > tok) add_durable_id(tok, (size_t)(cur - tok));
        }
    }
    HeapFree(GetProcessHeap(), 0, buf);
    return 1;
}

static void load_durables_config(HMODULE self_mod) {
    // Strictly opt-in: no hardcoded Store IDs.
    // Checks:
    //   1. <mod_dir>\mods.conf          ([durables] section, preferred shared config)
    //   2. <mod_dir>\..\mods.conf       (LARP root)
    //   3. <mod_dir>\durables.txt       (legacy file, only when mods.conf is absent)
    //   4. <mod_dir>\..\durables.txt
    //   5. LARP_DURABLES environment variable (comma-separated Store IDs or "*")
    wchar_t mod_path[MAX_PATH];
    DWORD len = GetModuleFileNameW(self_mod, mod_path, MAX_PATH);
    int shared = 0;
    if (len > 0 && len < MAX_PATH) {
        wchar_t* slash = wcsrchr(mod_path, L'\\');
        if (slash) {
            wchar_t cfg[MAX_PATH];
            size_t dir_len = (size_t)(slash - mod_path + 1);

            wchar_t parent[MAX_PATH];
            size_t p_len = 0;
            int has_parent = 0;
            memcpy(parent, mod_path, dir_len * sizeof(wchar_t));
            parent[dir_len - 1] = L'\0';
            wchar_t* ps = wcsrchr(parent, L'\\');
            if (ps) {
                p_len = (size_t)(ps - parent + 1);
                has_parent = 1;
            }

            if (build_path_in_dir(cfg, MAX_PATH, mod_path, dir_len, L"mods.conf")) {
                shared = load_mods_conf_file(cfg);
            }
            if (!shared && has_parent && build_path_in_dir(cfg, MAX_PATH, parent, p_len, L"mods.conf")) {
                shared = load_mods_conf_file(cfg);
            }
            if (!shared) {
                if (build_path_in_dir(cfg, MAX_PATH, mod_path, dir_len, L"durables.txt")) {
                    load_durables_from_file(cfg);
                }
                if (has_parent && build_path_in_dir(cfg, MAX_PATH, parent, p_len, L"durables.txt")) {
                    load_durables_from_file(cfg);
                }
            }
        }
    }

    DWORD req = GetEnvironmentVariableA("LARP_DURABLES", NULL, 0);
    if (req > 1) {
        if (req > MAX_CONFIG_SZ) {
            log_line("[xstore-durables] LARP_DURABLES exceeds %u bytes; ignored", MAX_CONFIG_SZ);
        } else {
            char* env_buf = (char*)HeapAlloc(GetProcessHeap(), 0, req);
            if (env_buf) {
                DWORD elen = GetEnvironmentVariableA("LARP_DURABLES", env_buf, req);
                if (elen > 0 && elen < req) {
                    const char* p = env_buf;
                    while (*p) {
                        const char* tok = p;
                        while (*p && *p != ',' && *p != ';') ++p;
                        add_durable_id(tok, (size_t)(p - tok));
                        if (*p == ',' || *p == ';') ++p;
                    }
                }
                HeapFree(GetProcessHeap(), 0, env_buf);
            }
        }
    }
}

static int is_configured_durable(const char* store_id) {
    if (!store_id || !store_id[0]) return 0;
    if (g_allow_all_durables) return 1;
    for (int i = 0; i < g_durable_count; ++i) {
        if (ascii_eq_ci(g_durables[i], store_id)) return 1;
    }
    return 0;
}

typedef struct {
    void* self;
    void* ctx;
} ResolveArgs;

static BOOL CALLBACK resolve_pkg_id_cb(PINIT_ONCE once, PVOID param, PVOID* ctx_out) {
    (void)once; (void)ctx_out;
    ResolveArgs* a = (ResolveArgs*)param;
    if (!g_orig_game_license_async || !g_orig_game_license_result || !g_orig_package_identifier) {
        return TRUE;
    }

    XAsyncBlock tmp;
    memset(&tmp, 0, sizeof(tmp));
    if (g_orig_game_license_async(a->self, a->ctx, &tmp) < 0) {
        return TRUE;
    }

    __declspec(align(8)) uint8_t lic[256];
    memset(lic, 0, sizeof(lic));
    if (g_orig_game_license_result(a->self, &tmp, lic) < 0) {
        return TRUE;
    }

    // sku_store_id is "<title_store_id>/0010"
    char title_store_id[20];
    size_t i = 0;
    for (; i < 18 && lic[i] != '\0' && lic[i] != '/'; ++i) {
        title_store_id[i] = (char)lic[i];
    }
    title_store_id[i] = '\0';
    if (i == 0) return TRUE;

    memset(g_pkg_id, 0, sizeof(g_pkg_id));
    if (g_orig_package_identifier(a->self, title_store_id, sizeof(g_pkg_id), (uint8_t*)g_pkg_id) >= 0 && g_pkg_id[0] != '\0') {
        g_pkg_id_ok = 1;
    }
    return TRUE;
}

static int32_t __stdcall hook_license_for_durables_async(void* self, void* ctx, const char* store_id, void* block) {
    if (is_configured_durable(store_id) && g_orig_license_for_package) {
        ResolveArgs args = { self, ctx };
        InitOnceExecuteOnce(&g_pkg_once, resolve_pkg_id_cb, &args, NULL);
        if (g_pkg_id_ok) {
            int32_t hr = g_orig_license_for_package(self, ctx, g_pkg_id, block);
            log_line("[xstore-durables] query store_id=%s -> MATCH -> pkg=%s -> VALID (hr=0x%08x)",
                     store_id ? store_id : "(null)", g_pkg_id, (unsigned)hr);
            return hr;
        }
        log_line("[xstore-durables] query store_id=%s -> MATCH but pkg_id resolution failed, falling back",
                 store_id ? store_id : "(null)");
    } else {
        log_line("[xstore-durables] query store_id=%s -> passthrough (not configured)",
                 store_id ? store_id : "(null)");
    }
    return g_orig_license_for_durables(self, ctx, store_id, block);
}

static int ptr_in_range(uintptr_t p, uintptr_t start, uintptr_t end) {
    return p >= start && p < end;
}

static void install_xstore_hook(HMODULE self_mod) {
    init_log_path(self_mod);
    load_durables_config(self_mod);
    if (!g_allow_all_durables && g_durable_count == 0) {
        // Strictly opt-in: leave LARP's vtable untouched if nothing is configured.
        log_line("[xstore-durables] no durables configured (mods.conf / durables.txt / LARP_DURABLES empty); staying inert");
        return;
    }
    log_line("[xstore-durables] loaded %d durable ID(s)%s", g_durable_count, g_allow_all_durables ? " (+ wildcard *)" : "");
    for (int i = 0; i < g_durable_count; ++i) {
        log_line("[xstore-durables]   id[%d] = %s", i, g_durables[i]);
    }

    // VI Tools: larp-more-better 0.9 keeps the XStore stub in larp_runtime.dll; older ones in the exe.
    HMODULE exe = GetModuleHandleW(L"larp_runtime.dll");
    if (!exe) exe = GetModuleHandleW(NULL);
    if (!exe) return;

    const uint8_t* base = (const uint8_t*)exe;
    const IMAGE_DOS_HEADER* dos = (const IMAGE_DOS_HEADER*)base;
    if (dos->e_magic != IMAGE_DOS_SIGNATURE) return;

    const IMAGE_NT_HEADERS64* nt = (const IMAGE_NT_HEADERS64*)(base + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE || nt->OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC) return;

    uintptr_t img_start = (uintptr_t)base;
    uintptr_t img_end   = img_start + (uintptr_t)nt->OptionalHeader.SizeOfImage;

    // xstore::PROVIDER (0dd112ac-7c24-448c-b92b-3960fb5bd30c)
    // followed immediately by xstore::IID_2026 (b09d803c-2414-4a05-82c6-66dfdc9e9a44)
    static const uint8_t kGuidPair[32] = {
        0xac, 0x12, 0xd1, 0x0d, 0x24, 0x7c, 0x8c, 0x44, 0xb9, 0x2b, 0x39, 0x60, 0xfb, 0x5b, 0xd3, 0x0c,
        0x3c, 0x80, 0x9d, 0xb0, 0x14, 0x24, 0x05, 0x4a, 0x82, 0xc6, 0x66, 0xdf, 0xdc, 0x9e, 0x9a, 0x44,
    };

    const IMAGE_SECTION_HEADER* sec = IMAGE_FIRST_SECTION(nt);
    for (WORD s = 0; s < nt->FileHeader.NumberOfSections; ++s) {
        if (!(sec[s].Characteristics & IMAGE_SCN_MEM_READ)) continue;
        if (sec[s].Characteristics & IMAGE_SCN_MEM_DISCARDABLE) continue;

        const uint8_t* start = base + sec[s].VirtualAddress;
        size_t size = sec[s].Misc.VirtualSize;
        if (size < 40) continue;

        for (size_t off = 0; off + 40 <= size; off += 4) {
            if (memcmp(start + off, kGuidPair, 32) != 0) continue;

            uintptr_t obj_addr = 0;
            memcpy(&obj_addr, start + off + 32, sizeof(obj_addr));
            if (!ptr_in_range(obj_addr, img_start, img_end - sizeof(uintptr_t))) continue;

            uintptr_t vtable_addr = 0;
            memcpy(&vtable_addr, (const void*)obj_addr, sizeof(vtable_addr));
            if (!ptr_in_range(vtable_addr, img_start, img_end - 76 * sizeof(uintptr_t))) continue;

            void** vtable = (void**)vtable_addr;
            if (!ptr_in_range((uintptr_t)vtable[20], img_start, img_end) ||
                !ptr_in_range((uintptr_t)vtable[28], img_start, img_end) ||
                !ptr_in_range((uintptr_t)vtable[29], img_start, img_end) ||
                !ptr_in_range((uintptr_t)vtable[65], img_start, img_end) ||
                !ptr_in_range((uintptr_t)vtable[71], img_start, img_end)) {
                continue;
            }

            g_orig_license_for_package  = (fn_license_for_package_async)vtable[20];
            g_orig_game_license_async   = (fn_game_license_async)vtable[28];
            g_orig_game_license_result  = (fn_game_license_result)vtable[29];
            g_orig_package_identifier   = (fn_package_identifier)vtable[65];
            g_orig_license_for_durables = (fn_license_for_durables_async)vtable[71];

            DWORD old_prot = 0;
            if (VirtualProtect(&vtable[71], sizeof(void*), PAGE_READWRITE, &old_prot)) {
                vtable[71] = (void*)&hook_license_for_durables_async;
                VirtualProtect(&vtable[71], sizeof(void*), old_prot, &old_prot);
                log_line("[xstore-durables] hooked xstore::VTABLE[71] (%p -> %p)",
                         (void*)g_orig_license_for_durables, (void*)&hook_license_for_durables_async);
            } else {
                log_line("[xstore-durables] VirtualProtect failed (err=%lu)", GetLastError());
            }
            return;
        }
    }
}

BOOL WINAPI DllMain(HINSTANCE hinst, DWORD reason, LPVOID reserved) {
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        DisableThreadLibraryCalls(hinst);
        install_xstore_hook(hinst);
    }
    return TRUE;
}
