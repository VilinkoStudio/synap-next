#include "workspace_header.h"

namespace {
struct Header {
  GtkWindow *window;
  FlView *view;
  GtkHeaderBar *bar;
  GtkWidget *back;
  GtkWidget *lenses;
  GtkWidget *menu;
  FlMethodChannel *channel;
};

void invoke(GtkWidget *button, gpointer data) {
  auto *header = static_cast<Header *>(data);
  const auto *command =
      static_cast<const char *>(g_object_get_data(G_OBJECT(button), "command"));
  const auto *lens =
      static_cast<const char *>(g_object_get_data(G_OBJECT(button), "lens"));
  if (lens && GTK_IS_TOGGLE_BUTTON(button) &&
      !gtk_toggle_button_get_active(GTK_TOGGLE_BUTTON(button)))
    return;
  g_autoptr(FlValue) value = lens ? fl_value_new_string(lens) : nullptr;
  gtk_widget_grab_focus(GTK_WIDGET(header->view));
  fl_method_channel_invoke_method(header->channel, command, value, nullptr,
                                  nullptr, nullptr);
}

void bind(Header *h, GtkWidget *item, const char *signal, const char *command,
          const char *lens = nullptr) {
  g_object_set_data_full(G_OBJECT(item), "command", g_strdup(command), g_free);
  g_object_set_data_full(G_OBJECT(item), "lens", g_strdup(lens), g_free);
  g_signal_connect(item, signal, G_CALLBACK(invoke), h);
}

GtkWidget *button(Header *h, const char *icon, const char *label,
                  const char *command) {
  GtkWidget *item = gtk_button_new_from_icon_name(icon, GTK_ICON_SIZE_BUTTON);
  gtk_widget_set_tooltip_text(item, label);
  atk_object_set_name(gtk_widget_get_accessible(item), label);
  bind(h, item, "clicked", command);
  gtk_widget_show(item);
  return item;
}

void add_action(Header *h, GtkWidget *menu, const char *label,
                const char *action, const char *lens = nullptr) {
  GtkWidget *item = gtk_menu_item_new_with_label(label);
  bind(h, item, "activate", action, lens);
  gtk_menu_shell_append(GTK_MENU_SHELL(menu), item);
}

void resized(GtkWidget *, GtkAllocation *allocation, gpointer data) {
  auto *h = static_cast<Header *>(data);
  gtk_widget_set_visible(h->lenses, allocation->width >= 720);
}

void method(FlMethodChannel *, FlMethodCall *call, gpointer data) {
  auto *h = static_cast<Header *>(data);
  const char *name = fl_method_call_get_name(call);
  if (g_str_equal(name, "attach")) {
    g_autoptr(FlValue) integrated = fl_value_new_bool(h->bar != nullptr);
    fl_method_call_respond_success(call, integrated, nullptr);
    return;
  }
  if (!g_str_equal(name, "update") || !h->bar) {
    fl_method_call_respond_not_implemented(call, nullptr);
    return;
  }
  FlValue *args = fl_method_call_get_args(call);
  const char *title =
      fl_value_get_string(fl_value_lookup_string(args, "title"));
  gtk_window_set_title(h->window, title);
  gtk_header_bar_set_title(h->bar, title);
  gtk_widget_set_visible(
      h->back, fl_value_get_bool(fl_value_lookup_string(args, "back")));

  GList *children = gtk_container_get_children(GTK_CONTAINER(h->lenses));
  for (GList *i = children; i; i = i->next)
    gtk_widget_destroy(GTK_WIDGET(i->data));
  g_list_free(children);
  GtkWidget *menu = gtk_menu_new();
  FlValue *lenses = fl_value_lookup_string(args, "lenses");
  GtkRadioButton *group = nullptr;
  GtkWidget *active_lens = nullptr;
  const char *selected =
      fl_value_get_string(fl_value_lookup_string(args, "lens"));
  for (size_t i = 0; i < fl_value_get_length(lenses); ++i) {
    const char *id = fl_value_get_string(fl_value_get_map_key(lenses, i));
    const char *label = fl_value_get_string(fl_value_get_map_value(lenses, i));
    GtkWidget *lens = gtk_radio_button_new_with_label_from_widget(group, label);
    group = GTK_RADIO_BUTTON(lens);
    gtk_toggle_button_set_mode(GTK_TOGGLE_BUTTON(lens), FALSE);
    if (g_str_equal(id, selected))
      active_lens = lens;
    g_object_set_data_full(G_OBJECT(lens), "lens-id", g_strdup(id), g_free);
    gtk_box_pack_start(GTK_BOX(h->lenses), lens, FALSE, FALSE, 0);
    gtk_widget_show(lens);
    add_action(h, menu, label, "lens", id);
  }
  if (active_lens)
    gtk_toggle_button_set_active(GTK_TOGGLE_BUTTON(active_lens), TRUE);
  children = gtk_container_get_children(GTK_CONTAINER(h->lenses));
  for (GList *i = children; i; i = i->next) {
    GtkWidget *item = GTK_WIDGET(i->data);
    bind(h, item, "clicked", "lens",
         static_cast<const char *>(
             g_object_get_data(G_OBJECT(item), "lens-id")));
  }
  g_list_free(children);
  add_action(h, menu, "新建记录", "capture");
  if (fl_value_get_bool(fl_value_lookup_string(args, "inspection")))
    add_action(h, menu, "上下文与检查", "inspector");
  add_action(h, menu, "设置", "settings");
  gtk_widget_show_all(menu);
  gtk_menu_button_set_popup(GTK_MENU_BUTTON(h->menu), menu);
  fl_method_call_respond_success(call, nullptr, nullptr);
}
} // namespace

void connect_workspace_header(FlView *view, GtkWindow *window,
                              GtkHeaderBar *bar) {
  g_autoptr(FlStandardMethodCodec) codec = fl_standard_method_codec_new();
  auto *channel = fl_method_channel_new(
      fl_engine_get_binary_messenger(fl_view_get_engine(view)), "synap/window",
      FL_METHOD_CODEC(codec));
  auto *h = new Header{window, view, bar, nullptr, nullptr, nullptr, channel};
  fl_method_channel_set_method_call_handler(
      channel, method, h,
      [](gpointer data) { delete static_cast<Header *>(data); });
  g_object_set_data_full(G_OBJECT(window), "workspace-channel", channel,
                         g_object_unref);
  if (!bar)
    return;
  gtk_header_bar_pack_start(
      bar, button(h, "sidebar-show-symbolic", "场景栏", "sidebar"));
  h->back = button(h, "go-previous-symbolic", "返回", "back");
  gtk_header_bar_pack_start(bar, h->back);
  gtk_widget_hide(h->back);
  h->menu = gtk_menu_button_new();
  gtk_button_set_image(
      GTK_BUTTON(h->menu),
      gtk_image_new_from_icon_name("open-menu-symbolic", GTK_ICON_SIZE_BUTTON));
  gtk_widget_set_tooltip_text(h->menu, "菜单");
  gtk_widget_show(h->menu);
  gtk_header_bar_pack_end(bar, h->menu);
  gtk_header_bar_pack_end(
      bar, button(h, "edit-find-symbolic", "搜索 (Ctrl+F)", "search"));
  h->lenses = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
  gtk_style_context_add_class(gtk_widget_get_style_context(h->lenses),
                              "linked");
  gtk_header_bar_pack_end(bar, h->lenses);
  g_signal_connect(window, "size-allocate", G_CALLBACK(resized), h);
}
