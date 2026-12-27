// A program as they were written before Wayland: it only knows X11, draws with
// the server's own font, and opens its menu by hand. It writes down what
// happens to it, and says it in its window too.
//   d a dialog   c copy   v paste   f full screen   b bigger   m move   q quit   x crash
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/Xatom.h>
#include <X11/keysym.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static Display *d; static GC gc; static Window w, menu, dialog; static int s;
static FILE *notes;
static void say(const char *t) { fprintf(notes, "%s\n", t); fflush(notes); }
static void draw(Window x, const char *t, unsigned long c) {
	XWindowAttributes a; XGetWindowAttributes(d, x, &a);
	XSetForeground(d, gc, c); XFillRectangle(d, x, gc, 0, 0, a.width, a.height);
	XSetForeground(d, gc, 0xffffff); XDrawRectangle(d, x, gc, 10, 10, a.width - 21, a.height - 21);
	XDrawString(d, x, gc, 24, 40, t, strlen(t));
}
int main(int argc, char **argv) {
	const char *title = strrchr(argv[0], '/'); title = title ? title + 1 : argv[0];
	char file[200]; snprintf(file, sizeof file, "/home/you/%s.txt", title); notes = fopen(file, "w");
	d = XOpenDisplay(0); if (!d) { say("no display"); return 3; }
	s = DefaultScreen(d); Window root = RootWindow(d, s);
	w = XCreateSimpleWindow(d, root, 0, 0, 420, 260, 0, 0, 0x204060);
	XStoreName(d, w, title);
	Atom del = XInternAtom(d, "WM_DELETE_WINDOW", 0), clip = XInternAtom(d, "CLIPBOARD", 0), utf = XInternAtom(d, "UTF8_STRING", 0), prop = XInternAtom(d, "BOX", 0), targets = XInternAtom(d, "TARGETS", 0);
	Atom st = XInternAtom(d, "_NET_WM_STATE", 0), full = XInternAtom(d, "_NET_WM_STATE_FULLSCREEN", 0);
	XSetWMProtocols(d, w, &del, 1);
	long mask = ExposureMask | KeyPressMask | ButtonPressMask | ButtonReleaseMask | StructureNotifyMask | FocusChangeMask | EnterWindowMask | LeaveWindowMask;
	XSelectInput(d, w, mask);
	gc = XCreateGC(d, w, 0, 0); Font f = XLoadFont(d, "fixed"); XSetFont(d, gc, f);
	XMapWindow(d, w);
	char line[256] = "waiting", copied[256] = ""; int on = 0;
	for (;;) {
		XEvent e; XNextEvent(d, &e); char out[400];
		if (e.type == Expose && e.xexpose.count == 0) { if (e.xexpose.window == w) draw(w, line, 0x204060); else if (e.xexpose.window == menu) draw(menu, "a menu", 0x803020); else draw(e.xexpose.window, "a dialog", 0x306030); }
		else if (e.type == KeyPress) {
			char b[32] = ""; KeySym k; int n = XLookupString(&e.xkey, b, 31, &k, 0); b[n > 0 ? n : 0] = 0;
			snprintf(line, 256, "key %s %s", XKeysymToString(k), n > 0 && b[0] >= 32 ? b : ""); say(line); draw(w, line, 0x204060);
			if (k == XK_c) { strcpy(copied, "Gr\xc3\xbc\xc3\x9f" "e from 1987"); XSetSelectionOwner(d, clip, w, e.xkey.time); }
			if (k == XK_v) XConvertSelection(d, clip, utf, prop, w, e.xkey.time);
			if (k == XK_f) { XEvent m = {0}; m.xclient.type = ClientMessage; m.xclient.window = w; m.xclient.message_type = st; m.xclient.format = 32; m.xclient.data.l[0] = 2; m.xclient.data.l[1] = full; XSendEvent(d, root, 0, SubstructureRedirectMask | SubstructureNotifyMask, &m); }
			if (k == XK_d) { dialog = XCreateSimpleWindow(d, root, 0, 0, 240, 100, 0, 0, 0x306030); XStoreName(d, dialog, "A question"); XSetTransientForHint(d, dialog, w); XSizeHints h = {0}; h.flags = PMinSize | PMaxSize; h.min_width = h.max_width = 240; h.min_height = h.max_height = 100; XSetWMNormalHints(d, dialog, &h); XSetWMProtocols(d, dialog, &del, 1); XSelectInput(d, dialog, mask); XMapWindow(d, dialog); }
			if (k == XK_b) { XResizeWindow(d, w, 500, 300); }
			if (k == XK_m) { XMoveWindow(d, w, 30, 50); }
			if (k == XK_q) return 0;
			if (k == XK_x) abort();
		} else if (e.type == ButtonPress) {
			snprintf(out, 400, "press %d in %s at %d,%d root %d,%d", e.xbutton.button, e.xbutton.window == w ? "window" : e.xbutton.window == menu ? "menu" : "dialog", e.xbutton.x, e.xbutton.y, e.xbutton.x_root, e.xbutton.y_root); say(out);
			if (on) { XUngrabPointer(d, CurrentTime); XDestroyWindow(d, menu); on = 0; say("menu closed"); }
			else if (e.xbutton.button == 3) {
				XSetWindowAttributes a = { .override_redirect = 1, .background_pixel = 0x803020, .event_mask = ExposureMask | ButtonPressMask };
				menu = XCreateWindow(d, root, e.xbutton.x_root, e.xbutton.y_root, 160, 120, 0, CopyFromParent, InputOutput, CopyFromParent, CWOverrideRedirect | CWBackPixel | CWEventMask, &a);
				XMapRaised(d, menu); XGrabPointer(d, menu, 1, ButtonPressMask, GrabModeAsync, GrabModeAsync, None, None, CurrentTime); on = 1; say("menu open");
			}
		} else if (e.type == ConfigureNotify) {
			snprintf(out, 400, "at %d,%d size %d,%d%s", e.xconfigure.x, e.xconfigure.y, e.xconfigure.width, e.xconfigure.height, e.xconfigure.window == w ? "" : " (dialog)"); say(out);
		} else if (e.type == FocusIn) say("focus in"); else if (e.type == FocusOut) say("focus out");
		else if (e.type == EnterNotify) say("enter"); else if (e.type == LeaveNotify) say("leave");
		else if (e.type == ClientMessage && (Atom)e.xclient.data.l[0] == del) { say("asked to close"); if (e.xclient.window == w) return 0; XDestroyWindow(d, e.xclient.window); }
		else if (e.type == SelectionRequest) {
			XSelectionRequestEvent *r = &e.xselectionrequest; XEvent n = {0}; n.xselection.type = SelectionNotify; n.xselection.requestor = r->requestor; n.xselection.selection = r->selection; n.xselection.target = r->target; n.xselection.time = r->time; n.xselection.property = r->property;
			if (r->target == targets) { Atom t[2] = { targets, utf }; XChangeProperty(d, r->requestor, r->property, XA_ATOM, 32, 0, (unsigned char *)t, 2); }
			else if (r->target == utf) XChangeProperty(d, r->requestor, r->property, utf, 8, 0, (unsigned char *)copied, strlen(copied));
			else n.xselection.property = None;
			XSendEvent(d, r->requestor, 0, 0, &n);
		} else if (e.type == SelectionNotify) {
			Atom t; int fm; unsigned long n = 0, left; unsigned char *p = 0;
			if (e.xselection.property) XGetWindowProperty(d, w, prop, 0, 60, 1, AnyPropertyType, &t, &fm, &n, &left, &p);
			snprintf(line, 256, "pasted %lu: %.200s", n + (e.xselection.property ? left : 0), p ? (char *)p : "nothing"); say(line); draw(w, line, 0x204060);
		}
	}
}
