#pragma once
#include <flutter_linux/flutter_linux.h>
#include <gtk/gtk.h>

void connect_workspace_header(FlView *view, GtkWindow *window,
                              GtkHeaderBar *header);
