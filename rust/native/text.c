// The door to ONNX Runtime, which runs the text model on a graphics card (DirectML) or on the processor.
//
// The library is opened while the program runs: it comes from another compiler, and without it the program must still say what is wrong.
// Every function gives 0 or a pointer when it went well; otherwise the reason is in `error`.
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#define COBJMACROS
#include <windows.h>
#include <initguid.h>
#include <dxgi.h>
#else
#include <dlfcn.h>
#endif
#include <stdio.h>

#include "onnxruntime/onnxruntime_c_api.h"

typedef struct SmText {
    const OrtApi *api;
    OrtEnv *env;
    OrtMemoryInfo *memory;
} SmText;

typedef struct SmModel {
    const SmText *text;
    OrtSession *session;
} SmModel;

typedef struct SmAdapter {
    uint64_t memory;
    int32_t number;
    uint32_t vendor;
    char name[256];
} SmAdapter;

static int failed(const OrtApi *api, OrtStatus *status, char *error, size_t room) {
    if (!status)
        return 0;
    snprintf(error, room, "%s", api->GetErrorMessage(status));
    api->ReleaseStatus(status);
    return -1;
}

void sm_text_close(SmText *t) {
    if (!t)
        return;
    if (t->memory)
        t->api->ReleaseMemoryInfo(t->memory);
    if (t->env)
        t->api->ReleaseEnv(t->env);
    free(t);
}

// library: the full path, in the characters of the system.
SmText *sm_text_open(const ORTCHAR_T *library, char *error, size_t room) {
    const OrtApiBase *(ORT_API_CALL *base)(void) = NULL;
#ifdef _WIN32
    HMODULE module = LoadLibraryExW(library, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!module) {
        snprintf(error, room, "onnxruntime.dll cannot be loaded, error %lu", GetLastError());
        return NULL;
    }
    base = (const OrtApiBase *(ORT_API_CALL *)(void))(void (*)(void))GetProcAddress(module, "OrtGetApiBase");
#else
    void *module = dlopen(library, RTLD_NOW | RTLD_LOCAL);
    if (!module) {
        snprintf(error, room, "%s", dlerror());
        return NULL;
    }
    *(void **)&base = dlsym(module, "OrtGetApiBase");
#endif
    const OrtApi *api = base ? base()->GetApi(ORT_API_VERSION) : NULL;
    if (!api) {
        snprintf(error, room, "this version of ONNX Runtime is too old");
        return NULL;
    }
    SmText *t = calloc(1, sizeof(*t));
    if (!t)
        return NULL;
    t->api = api;
    if (failed(api, api->CreateEnv(ORT_LOGGING_LEVEL_FATAL, "skipmark", &t->env), error, room) ||
        failed(api, api->DisableTelemetryEvents(t->env), error, room) ||
        failed(api, api->CreateCpuMemoryInfo(OrtArenaAllocator, OrtMemTypeDefault, &t->memory), error, room)) {
        sm_text_close(t);
        return NULL;
    }
    return t;
}

static int set_up(const OrtApi *api, OrtSessionOptions *o, int adapter, int alone, int threads, const int64_t *size, char *error, size_t room) {
    static const char *const names[] = {"n", "h", "w"};
    if (failed(api, api->SetSessionExecutionMode(o, ORT_SEQUENTIAL), error, room) || failed(api, api->DisableMemPattern(o), error, room) ||
        failed(api, api->SetSessionGraphOptimizationLevel(o, ORT_ENABLE_ALL), error, room) ||
        failed(api, api->SetInterOpNumThreads(o, 1), error, room) || failed(api, api->SetIntraOpNumThreads(o, threads), error, room) ||
        failed(api, api->AddSessionConfigEntry(o, "session.intra_op.allow_spinning", "0"), error, room))
        return -1;
    for (int k = 0; k < 3; k++)
        if (size[k] > 0 && failed(api, api->AddFreeDimensionOverrideByName(o, names[k], size[k]), error, room))
            return -1;
    if (adapter >= 0) {
        char number[16];
        snprintf(number, sizeof(number), "%d", adapter);
        const char *const keys[] = {"device_id", "disable_metacommands"}, *const values[] = {number, alone ? "true" : "false"};
        if (failed(api, api->SessionOptionsAppendExecutionProvider(o, "DML", keys, values, 2), error, room))
            return -1;
    }
    return 0;
}

// adapter: the number of a graphics card, -1 = the processor. alone: without the ready-made parts of its driver.
// size: pictures, height, width; 0 = any.
SmModel *sm_model_new(const SmText *t, const void *model, size_t length, int adapter, int alone, int threads, const int64_t *size, char *error,
                      size_t room) {
    const OrtApi *api = t->api;
    OrtSessionOptions *options = NULL;
    SmModel *m = calloc(1, sizeof(*m));
    if (!m || failed(api, api->CreateSessionOptions(&options), error, room)) {
        free(m);
        return NULL;
    }
    m->text = t;
    if (set_up(api, options, adapter, alone, threads, size, error, room) ||
        failed(api, api->CreateSessionFromArray(t->env, model, length, options, &m->session), error, room)) {
        free(m);
        m = NULL;
    }
    api->ReleaseSessionOptions(options);
    return m;
}

void sm_model_free(SmModel *m) {
    if (!m)
        return;
    m->text->api->ReleaseSession(m->session);
    free(m);
}

// in: n pictures of 3 x h x w numbers. out: n maps of h / 4 x w / 4 scores.
int sm_model_run(const SmModel *m, const float *in, int64_t n, int64_t h, int64_t w, float *out, char *error, size_t room) {
    static const char *const from[] = {"image"}, *const to[] = {"text"};
    const OrtApi *api = m->text->api;
    const int64_t size[] = {n, 3, h, w}, small[] = {n, 1, h / 4, w / 4};
    OrtValue *image = NULL, *text = NULL;
    int bad = failed(api, api->CreateTensorWithDataAsOrtValue(m->text->memory, (void *)in, sizeof(float) * n * 3 * h * w, size, 4,
                                                              ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &image), error, room) ||
              failed(api, api->CreateTensorWithDataAsOrtValue(m->text->memory, out, sizeof(float) * n * (h / 4) * (w / 4), small, 4,
                                                              ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &text), error, room) ||
              failed(api, api->Run(m->session, NULL, from, (const OrtValue *const *)&image, 1, to, 1, &text), error, room);
    if (image)
        api->ReleaseValue(image);
    if (text)
        api->ReleaseValue(text);
    return bad ? -1 : 0;
}

// Direct3D wants to be used from a thread that said so.
void sm_text_thread(void) {
#ifdef _WIN32
    CoInitializeEx(NULL, COINIT_MULTITHREADED);
#endif
}

// The graphics cards of this computer, with the numbers DirectML knows them by. Returns how many there are.
int sm_adapters(SmAdapter *to, int room) {
    int count = 0;
#ifdef _WIN32
    IDXGIFactory1 *factory = NULL;
    if (FAILED(CreateDXGIFactory1(&IID_IDXGIFactory1, (void **)&factory)))
        return 0;
    IDXGIAdapter1 *adapter;
    for (UINT k = 0; count < room && IDXGIFactory1_EnumAdapters1(factory, k, &adapter) == S_OK; k++) {
        DXGI_ADAPTER_DESC1 d;
        if (SUCCEEDED(IDXGIAdapter1_GetDesc1(adapter, &d)) && !(d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE)) {
            SmAdapter *a = &to[count++];
            *a = (SmAdapter){.memory = d.DedicatedVideoMemory, .number = (int32_t)k, .vendor = d.VendorId};
            WideCharToMultiByte(CP_UTF8, 0, d.Description, -1, a->name, sizeof(a->name) - 1, NULL, NULL);
        }
        IDXGIAdapter1_Release(adapter);
    }
    IDXGIFactory1_Release(factory);
#else
    (void)to, (void)room;
#endif
    return count;
}
