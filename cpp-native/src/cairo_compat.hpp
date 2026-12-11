#pragma once

// Declare the Cairo functions used here so the renderer can link against
// libcairo.so.2 on systems without Cairo development headers.
extern "C" {
struct _cairo;
struct _cairo_surface;
using cairo_t = _cairo;
using cairo_surface_t = _cairo_surface;

struct cairo_text_extents_t {
    double x_bearing;
    double y_bearing;
    double width;
    double height;
    double x_advance;
    double y_advance;
};

cairo_surface_t* cairo_image_surface_create_for_data(unsigned char*, int, int, int, int);
cairo_t* cairo_create(cairo_surface_t*);
void cairo_destroy(cairo_t*);
void cairo_surface_destroy(cairo_surface_t*);
void cairo_surface_flush(cairo_surface_t*);
int cairo_status(cairo_t*);
int cairo_surface_status(cairo_surface_t*);
void cairo_set_source_rgba(cairo_t*, double, double, double, double);
void cairo_set_operator(cairo_t*, int);
void cairo_set_line_width(cairo_t*, double);
void cairo_new_path(cairo_t*);
void cairo_move_to(cairo_t*, double, double);
void cairo_line_to(cairo_t*, double, double);
void cairo_arc(cairo_t*, double, double, double, double, double);
void cairo_rectangle(cairo_t*, double, double, double, double);
void cairo_close_path(cairo_t*);
void cairo_fill(cairo_t*);
void cairo_fill_preserve(cairo_t*);
void cairo_stroke(cairo_t*);
void cairo_select_font_face(cairo_t*, const char*, int, int);
void cairo_set_font_size(cairo_t*, double);
void cairo_text_extents(cairo_t*, const char*, cairo_text_extents_t*);
void cairo_show_text(cairo_t*, const char*);
void cairo_debug_reset_static_data(void);
}
