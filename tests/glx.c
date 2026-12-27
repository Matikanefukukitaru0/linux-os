// Draws in 3D the way games did before Wayland: with GLX. One colour all over.
#include <GL/glx.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <stdio.h>
#include <unistd.h>

int main() {
	FILE *f = fopen("/home/you/glx.txt", "w");
	Display *d = XOpenDisplay(0);
	int s = DefaultScreen(d), n = 0, want[] = { GLX_RENDER_TYPE, GLX_RGBA_BIT, GLX_DOUBLEBUFFER, 1, GLX_RED_SIZE, 8, GLX_DEPTH_SIZE, 24, None };
	GLXFBConfig *c = glXChooseFBConfig(d, s, want, &n);
	if (!n) { fprintf(f, "no way to draw\n"); return 1; }
	XVisualInfo *v = glXGetVisualFromFBConfig(d, c[0]);
	XSetWindowAttributes a = { .colormap = XCreateColormap(d, RootWindow(d, s), v->visual, AllocNone), .event_mask = StructureNotifyMask };
	Window w = XCreateWindow(d, RootWindow(d, s), 0, 0, 400, 300, 0, v->depth, InputOutput, v->visual, CWColormap | CWBorderPixel | CWEventMask, &a);
	XStoreName(d, w, "glx"); XMapWindow(d, w);
	GLXContext x = glXCreateNewContext(d, c[0], GLX_RGBA_TYPE, 0, 1);
	glXMakeCurrent(d, w, x);
	fprintf(f, "%s, OpenGL %s\n", glGetString(GL_RENDERER), glGetString(GL_VERSION)); fflush(f);
	for (;;) {
		XEvent e;
		while (XPending(d)) { XNextEvent(d, &e); if (e.type == ConfigureNotify) { glViewport(0, 0, e.xconfigure.width, e.xconfigure.height); fprintf(f, "at %d,%d size %d,%d\n", e.xconfigure.x, e.xconfigure.y, e.xconfigure.width, e.xconfigure.height); fflush(f); } }
		glClearColor(0x33 / 255.0, 0x66 / 255.0, 0x99 / 255.0, 1); glClear(GL_COLOR_BUFFER_BIT); glXSwapBuffers(d, w); usleep(20000);
	}
}
