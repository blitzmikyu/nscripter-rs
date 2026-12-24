#!/usr/bin/env python3
"""Restructure the injection: fire input only when the engine is blocked in an
input-wait mode; let timer/effect events process naturally otherwise. The key
structural fix: inject inside the SDL_WaitEvent loop iteration, not before it,
so real pending events don't starve the injector."""
SRC = "/tmp/oracle-tree/src/onsyuri"
path = f"{SRC}/ONScripter_event.cpp"
src = open(path).read()

# find and remove the existing pre-loop injection block
start = src.find("    onsAcInit();\n    if (ons_ac_max >= 0){")
end_marker = "            // not in an input wait at all — pump one zero-time event cycle to\n            // avoid busy-spinning the harness\n            SDL_Delay(1);\n            return;\n        }\n    }\n"
end = src.find(end_marker)
assert start >= 0 and end > start, "injection block anchors"
end += len(end_marker)
src = src[:start] + "    onsAcInit();\n" + src[end:]

# now inject inside the wait loop: after the motion-coalescing, before the
# switch — if the event is a user-initiated non-input event (timer/music),
# process normally; but when the ONLY thing happening is blocking for input
# and no real input is pending, synthesize the input.
old = '''    while ( SDL_WaitEvent(&event) ) {
        tmp_event = event; // fix android long click problem'''
new = '''    while ( true ) {
        // oracle input injection: when the engine is blocked in an input-wait
        // mode and no real input event is pending, synthesize input instead of
        // blocking on SDL_WaitEvent. Non-input events (timers, audio) are
        // processed normally through the real loop.
        if (ons_ac_max >= 0){
            if (ons_ac_count >= ons_ac_max){
                quit();
                exit(0);
            }
            bool input_wait = (event_mode & (WAIT_INPUT_MODE | WAIT_BUTTON_MODE | WAIT_TEXT_MODE)) != 0;
            bool have_real_input = false;
            SDL_Event peek;
            if (SDL_PeepEvents(&peek, 1, SDL_PEEKEVENT, SDL_FIRSTEVENT, SDL_LASTEVENT) > 0){
                if (peek.type == SDL_MOUSEBUTTONDOWN || peek.type == SDL_MOUSEBUTTONUP ||
                    peek.type == SDL_KEYDOWN || peek.type == SDL_KEYUP)
                    have_real_input = true;
            }
            if (input_wait && !have_real_input){
                ons_ac_count++;
                ButtonLink *bl = root_button_link.next;
                int best_no = -1;
                while (bl){
                    if (bl->no > 0 && (best_no < 0 || bl->no < best_no)) best_no = bl->no;
                    bl = bl->next;
                }
                fprintf(stderr, "AC inject emode=%x best_no=%d count=%d\\n", event_mode, best_no, ons_ac_count);
                if ((event_mode & WAIT_BUTTON_MODE) && best_no > 0){
                    current_button_state.button = best_no;
                    sprintf(current_button_state.str, "S%d", best_no);
                } else {
                    current_button_state.button = 0;
                    sprintf(current_button_state.str, "LCLICK");
                }
                if (!(event_mode & (WAIT_TEXT_MODE)))
                    skip_mode |= SKIP_TO_EOL;
                stopAnimation( clickstr_state );
                skip_mode &= ~SKIP_NORMAL;
                return;
            }
            // not an input wait: bound the harness wall time — if a real event
            // is pending process it, else wait briefly for timers
        }
        if (!SDL_WaitEvent(&event)) break;
        tmp_event = event; // fix android long click problem'''
assert old in src, "wait loop anchor"
src = src.replace(old, new, 1)
open(path, "w").write(src)
print("restructured injection")
