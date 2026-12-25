#!/usr/bin/env python3
"""Oracle instrumentation patch v3 — framebuffer capture instrumentation.

Extends the live oracle tree (transcript + input-wait autoclick already
applied) with deterministic SDL framebuffer dumps: immediately BEFORE each
autoclick injection — where the engine sits idle at an input-wait boundary,
the exact semantic beat the Rust nscripter-visual harness captures at —
dump the screen surface normalized to RGBA8 row-major plus a fnv1a-64 hash.
Output: $ONS_FRAMEDUMP/frame-NNNNN.rgba + frames.jsonl index, numbered by
the autoclick count so transcript rows and frames share one timeline.

Test-oracle tooling, never part of the nscripter-rs engine.
Applied to the /tmp/oracle-tree copy only. Idempotent.
"""

SRC = "/tmp/oracle-tree/src/onsyuri"

# ---------- ONScripter.cpp: framedump helpers ----------
path = f"{SRC}/ONScripter.cpp"
src = open(path).read()

if "onsFrameDump" not in src:
    helper = '''
/* ---- oracle framebuffer-dump instrumentation (test harness only) ---- */
static FILE *ons_fd_index = NULL;
static char ons_fd_dir[512] = {0};
static bool ons_fd_init = false;
static void onsFrameDumpInitImpl()
{
    if (ons_fd_init) return;
    ons_fd_init = true;
    const char *d = getenv("ONS_FRAMEDUMP");
    if (!d) return;
    strncpy(ons_fd_dir, d, sizeof(ons_fd_dir)-1);
    char ipath[600];
    snprintf(ipath, sizeof(ipath), "%s/frames.jsonl", ons_fd_dir);
    ons_fd_index = fopen(ipath, "wb");
}
/* dump the screen surface normalized to RGBA8 row-major. */
static void onsFrameDumpImpl(SDL_Surface *screen, const char *label, long counter)
{
    if (!screen) return;
    onsFrameDumpInitImpl();
    if (!ons_fd_index) return;
    SDL_LockSurface(screen);
    char fpath[600];
    snprintf(fpath, sizeof(fpath), "%s/frame-%05ld.rgba", ons_fd_dir, counter);
    FILE *fp = fopen(fpath, "wb");
    if (!fp){ SDL_UnlockSurface(screen); return; }
    int w = screen->w, h = screen->h;
    unsigned long long h64 = 1469598103934665603ULL;
    for (int y = 0; y < h; y++){
        const unsigned char *row = (const unsigned char*)screen->pixels + y * screen->pitch;
        for (int x = 0; x < w; x++){
            unsigned char rgba[4] = {0,0,0,255};
            if (screen->format->BytesPerPixel == 4){
                const unsigned char *px = row + x*4;
                unsigned int pix = *(const unsigned int*)px;
                rgba[0] = (unsigned char)((pix & screen->format->Rmask) >> screen->format->Rshift);
                rgba[1] = (unsigned char)((pix & screen->format->Gmask) >> screen->format->Gshift);
                rgba[2] = (unsigned char)((pix & screen->format->Bmask) >> screen->format->Bshift);
                rgba[3] = 255;
            }
            else if (screen->format->BytesPerPixel == 3){
                rgba[0] = row[x*3+0]; rgba[1] = row[x*3+1]; rgba[2] = row[x*3+2];
            }
            fwrite(rgba, 1, 4, fp);
            for (int k = 0; k < 4; k++){
                h64 ^= rgba[k]; h64 *= 1099511628211ULL;
            }
        }
    }
    fclose(fp);
    SDL_UnlockSurface(screen);
    fprintf(ons_fd_index, "{\\"frame\\":%ld,\\"label\\":\\"%s\\",\\"w\\":%d,\\"h\\":%d,\\"fnv64\\":\\"%016llx\\"}\\n",
            counter, label, w, h, h64);
    fflush(ons_fd_index);
}
extern "C" void onsFrameDump(SDL_Surface *screen, const char *label, long counter)
{
    onsFrameDumpImpl(screen, label, counter);
}
/* ---- end framebuffer instrumentation ---- */
'''
    idx = src.find('#define')
    src = src[:idx] + helper + "\n" + src[idx:]
    open(path, "w").write(src)
    print("patched ONScripter.cpp (framedump helpers)")
else:
    print("ONScripter.cpp already has framedump helpers")

# ---------- ONScripter_event.cpp: capture before click injection ----------
path = f"{SRC}/ONScripter_event.cpp"
src = open(path).read()

if "onsFrameDump" not in src:
    helper3 = '''
/* oracle framedump extern */
extern "C" void onsFrameDump(SDL_Surface *screen, const char *label, long counter);
'''
    idx = src.find('#define')
    src = src[:idx] + helper3 + "\n" + src[idx:]

    # capture at the input-wait idle point, before the injection mutates state.
    old = '''            if (input_wait && !have_real_input){
                ons_ac_count++;
                ButtonLink *bl = root_button_link.next;'''
    new = '''            if (input_wait && !have_real_input){
                ons_ac_count++;
                if (accumulation_surface)
                    onsFrameDump(accumulation_surface, "preclick", ons_ac_count);
                ButtonLink *bl = root_button_link.next;'''
    assert old in src, "autoclick injection anchor missing"
    src = src.replace(old, new, 1)
    open(path, "w").write(src)
    print("patched ONScripter_event.cpp (preclick capture)")
else:
    print("ONScripter_event.cpp already has framedump capture")

print("oracle framedump instrumentation applied")
