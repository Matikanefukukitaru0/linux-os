/* Something that turns, drawn with OpenGL. Says who draws it, and how fast. */
#include <EGL/egl.h>
#include <GLES2/gl2.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wayland-client.h>
#include <wayland-egl.h>
#include "xdg-shell.h"

static struct wl_compositor *compositor;
static struct xdg_wm_base *base;
static int width = 640, height = 480, over;
static struct wl_egl_window *native;

static void ping(void *d, struct xdg_wm_base *b, uint32_t s) { xdg_wm_base_pong(b, s); }
static const struct xdg_wm_base_listener base_events = {ping};
static void found(void *d, struct wl_registry *r, uint32_t n, const char *what, uint32_t v) {
    if (!strcmp(what, "wl_compositor")) compositor = wl_registry_bind(r, n, &wl_compositor_interface, 4);
    if (!strcmp(what, "xdg_wm_base")) xdg_wm_base_add_listener(base = wl_registry_bind(r, n, &xdg_wm_base_interface, 1), &base_events, 0);
}
static void lost(void *d, struct wl_registry *r, uint32_t n) {}
static const struct wl_registry_listener registry_events = {found, lost};
static void ready(void *d, struct xdg_surface *s, uint32_t n) { xdg_surface_ack_configure(s, n); }
static const struct xdg_surface_listener surface_events = {ready};
static void size(void *d, struct xdg_toplevel *t, int32_t w, int32_t h, struct wl_array *a) {
    if (w > 0 && h > 0) {
        width = w, height = h;
        if (native) wl_egl_window_resize(native, w, h, 0, 0);
    }
}
static void end(void *d, struct xdg_toplevel *t) { over = 1; }
static const struct xdg_toplevel_listener window_events = {size, end};

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}
static GLuint shader(GLenum kind, const char *text) {
    GLuint s = glCreateShader(kind);
    glShaderSource(s, 1, &text, 0);
    glCompileShader(s);
    return s;
}

/* writes into spin.txt who draws, then the pictures of each second */
int main(void) {
    FILE *say = fopen("spin.txt", "w");
    if (!say) return 1;
    struct wl_display *d = wl_display_connect(0);
    if (!d) return 1;
    struct wl_registry *r = wl_display_get_registry(d);
    wl_registry_add_listener(r, &registry_events, 0);
    wl_display_roundtrip(d);
    struct wl_surface *s = wl_compositor_create_surface(compositor);
    struct xdg_surface *x = xdg_wm_base_get_xdg_surface(base, s);
    xdg_surface_add_listener(x, &surface_events, 0);
    struct xdg_toplevel *t = xdg_surface_get_toplevel(x);
    xdg_toplevel_add_listener(t, &window_events, 0);
    xdg_toplevel_set_title(t, "Spin");
    wl_surface_commit(s);
    wl_display_roundtrip(d);

    EGLDisplay e = eglGetDisplay((EGLNativeDisplayType)d);
    EGLConfig c;
    EGLint got;
    const EGLint want[] = {EGL_SURFACE_TYPE, EGL_WINDOW_BIT, EGL_RED_SIZE, 8, EGL_DEPTH_SIZE, 16, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT, EGL_NONE};
    const EGLint two[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
    if (!eglInitialize(e, 0, 0) || !eglChooseConfig(e, want, &c, 1, &got) || !got) return 2;
    EGLContext k = eglCreateContext(e, c, EGL_NO_CONTEXT, two);
    native = wl_egl_window_create(s, width, height);
    EGLSurface w = eglCreateWindowSurface(e, c, (EGLNativeWindowType)native, 0);
    if (!eglMakeCurrent(e, w, w, k)) return 3;
    fprintf(say, "%s, %s\n", glGetString(GL_RENDERER), glGetString(GL_VERSION));
    fflush(say);

    GLuint p = glCreateProgram();
    glAttachShader(p, shader(GL_VERTEX_SHADER, "attribute vec3 at; uniform float a; varying vec3 c;"
        "void main() { c = at * .5 + .5; gl_Position = vec4(at.x * cos(a) - at.z * sin(a), at.y, at.x * sin(a) * .5 + at.z * cos(a) * .5, 1.5); }"));
    glAttachShader(p, shader(GL_FRAGMENT_SHADER, "precision mediump float; varying vec3 c; void main() { gl_FragColor = vec4(c, 1.); }"));
    glLinkProgram(p);
    glUseProgram(p);
    static const float cube[] = {-1,-1,-1, 1,-1,-1, 1,1,-1, -1,1,-1, -1,-1,1, 1,-1,1, 1,1,1, -1,1,1};
    static const unsigned char faces[] = {0,1,2, 0,2,3, 4,5,6, 4,6,7, 0,1,5, 0,5,4, 3,2,6, 3,6,7, 0,3,7, 0,7,4, 1,2,6, 1,6,5};
    glBindAttribLocation(p, 0, "at");
    glVertexAttribPointer(glGetAttribLocation(p, "at"), 3, GL_FLOAT, 0, 0, cube);
    glEnableVertexAttribArray(glGetAttribLocation(p, "at"));
    glEnable(GL_DEPTH_TEST);
    double began = now(), second = began;
    int pictures = 0;
    while (!over) {
        glViewport(0, 0, width, height);
        /* a colour of its own in the corners, for the test to find */
        glClearColor(0.2, 0.4, 0.6, 1);
        glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
        glUniform1f(glGetUniformLocation(p, "a"), now() - began);
        glDrawElements(GL_TRIANGLES, 36, GL_UNSIGNED_BYTE, faces);
        eglSwapBuffers(e, w);
        wl_display_dispatch_pending(d);
        pictures++;
        if (now() - second >= 1) {
            fprintf(say, "%d\n", pictures);
            fflush(say);
            pictures = 0, second = now();
        }
    }
    eglTerminate(e);
    return 0;
}
