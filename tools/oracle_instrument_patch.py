#!/usr/bin/env python3
"""Oracle instrumentation patch v2 — applied to the /tmp/oracle-tree copy only.

Test-oracle tooling, never part of the nscripter-rs engine.
"""
import re

SRC = "/tmp/oracle-tree/src/onsyuri"

# ---------- 1. ONScripter.cpp: transcript owner + hooks ----------
path = f"{SRC}/ONScripter.cpp"
src = open(path).read()

helper = '''
/* ---- oracle transcript instrumentation (test harness only) ---- */
#include <stdio.h>
#include <stdarg.h>
FILE *ons_transcript_fp = NULL;
static bool ons_transcript_init = false;
void onsTranscriptInit()
{
    if (ons_transcript_init) return;
    ons_transcript_init = true;
    const char *tp = getenv("ONS_TRANSCRIPT");
    if (tp) ons_transcript_fp = fopen(tp, "wb");
}
void onsTranscriptRow(const char *fmt, ...)
{
    if (!ons_transcript_fp) return;
    va_list ap;
    va_start(ap, fmt);
    vfprintf(ons_transcript_fp, fmt, ap);
    va_end(ap);
    fputc('\\n', ons_transcript_fp);
    fflush(ons_transcript_fp);
}
void onsTranscriptText(const char *bytes)
{
    if (!ons_transcript_fp) return;
    fputs("text\\t", ons_transcript_fp);
    for (const char *p = bytes; *p; p++){
        if (*p == '\\n') fputs("\\\\n", ons_transcript_fp);
        else if (*p == '\\t') fputs("\\\\t", ons_transcript_fp);
        else fputc(*p, ons_transcript_fp);
    }
    fputc('\\n', ons_transcript_fp);
    fflush(ons_transcript_fp);
}
/* ---- end oracle instrumentation ---- */
'''
idx = src.find('#define')
src = src[:idx] + helper + "\n" + src[idx:]

old = '''    if (script_h.isText()){
        if ( current_mode == DEFINE_MODE ) errorAndExit( "text cannot be displayed in define section." );
        return textCommand();
    }'''
new = '''    if (script_h.isText()){
        if ( current_mode == DEFINE_MODE ) errorAndExit( "text cannot be displayed in define section." );
        onsTranscriptInit();
        if (ons_transcript_fp) onsTranscriptText(cmd);
        return textCommand();
    }'''
assert old in src, "parseLine text anchor missing"
src = src.replace(old, new, 1)

old2 = '''        for (int i=0 ; i<fh.num ; i++){
            if ( !strcmp( fh.func[i].command, cmd ) ){
                //if (saveon_flag) saveSaveFile(false);
                return (this->*fh.func[i].method)();
            }
        }'''
new2 = '''        for (int i=0 ; i<fh.num ; i++){
            if ( !strcmp( fh.func[i].command, cmd ) ){
                //if (saveon_flag) saveSaveFile(false);
                onsTranscriptInit();
                if (ons_transcript_fp) onsTranscriptRow("cmd\\t%s", cmd);
                return (this->*fh.func[i].method)();
            }
        }'''
assert old2 in src, "parseLine cmd anchor missing"
src = src.replace(old2, new2, 1)
open(path, "w").write(src)
print("patched ONScripter.cpp")

# ---------- 2. ONScripter_text.cpp: clickwait/newpage rows ----------
path = f"{SRC}/ONScripter_text.cpp"
src = open(path).read()
helper2 = '''
/* oracle instrumentation externs */
extern void onsTranscriptInit();
extern void onsTranscriptRow(const char *fmt, ...);
extern FILE *ons_transcript_fp;
'''
idx = src.find('#define')
if idx < 0:
    idx = src.find('\n', src.find('#include'))
src = src[:idx] + helper2 + "\n" + src[idx:]

n1 = src.count("        clickstr_state = CLICK_WAIT;\n        if (doClickEnd()) return false;")
src = src.replace(
    "        clickstr_state = CLICK_WAIT;\n        if (doClickEnd()) return false;",
    "        clickstr_state = CLICK_WAIT;\n        onsTranscriptInit(); if (ons_transcript_fp) onsTranscriptRow(\"clickwait\");\n        if (doClickEnd()) return false;",
)
n2 = src.count("        clickstr_state = CLICK_NEWPAGE;\n        if (doClickEnd()) return false;")
src = src.replace(
    "        clickstr_state = CLICK_NEWPAGE;\n        if (doClickEnd()) return false;",
    "        clickstr_state = CLICK_NEWPAGE;\n        onsTranscriptInit(); if (ons_transcript_fp) onsTranscriptRow(\"newpage\");\n        if (doClickEnd()) return false;",
)
open(path, "w").write(src)
print(f"patched ONScripter_text.cpp (clickwait sites {n1}, newpage sites {n2})")

# ---------- 3. ONScripter_event.cpp: autoclick injection ----------
path = f"{SRC}/ONScripter_event.cpp"
src = open(path).read()
helper3 = '''
/* oracle autoclick injection (test harness only) */
#include <stdio.h>
static int ons_ac_max = -1;
static int ons_ac_count = 0;
static bool ons_ac_init = false;
static void onsAcInit()
{
    if (ons_ac_init) return;
    ons_ac_init = true;
    const char *ac = getenv("ONS_AUTOCLICK");
    if (ac) ons_ac_max = atoi(ac);
}
'''
idx = src.find('#define')
src = src[:idx] + helper3 + "\n" + src[idx:]

old3 = '''void ONScripter::runEventLoop()
{
    SDL_Event event, tmp_event;

    while ( SDL_WaitEvent(&event) ) {'''
new3 = '''void ONScripter::runEventLoop()
{
    SDL_Event event, tmp_event;

    onsAcInit();
    if (ons_ac_max >= 0){
        if (ons_ac_count >= ons_ac_max){
            quit();
            exit(0);
        }
        if (!SDL_PollEvent(&event)){
            ons_ac_count++;
            SDL_Event downev, upev;
            memset(&downev, 0, sizeof(downev));
            memset(&upev, 0, sizeof(upev));
            downev.type = SDL_MOUSEBUTTONDOWN;
            downev.button.button = SDL_BUTTON_LEFT;
            downev.button.x = 400;
            downev.button.y = 300;
            upev.type = SDL_MOUSEBUTTONUP;
            upev.button.button = SDL_BUTTON_LEFT;
            upev.button.x = 400;
            upev.button.y = 300;
            current_button_state.event_type = downev.type;
            current_button_state.event_button = downev.button.button;
            if (mousePressEvent( &downev.button )) return;
            current_button_state.event_type = upev.type;
            current_button_state.event_button = upev.button.button;
            if (mousePressEvent( &upev.button )) return;
            current_button_state.button = 1;
            return;
        }
    }

    while ( SDL_WaitEvent(&event) ) {'''
assert old3 in src, "runEventLoop anchor missing"
src = src.replace(old3, new3, 1)
open(path, "w").write(src)
print("patched ONScripter_event.cpp")
print("oracle instrumentation applied")
