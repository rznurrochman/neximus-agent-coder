/**
 * Raven - widgets/button.c
 * Button (Slate SButton): a clickable frame around one child, usually a label.
 */

#include "common.h"

typedef struct rvn_button_t {
	rvn_widget_t base;
	RButtonStyle style;
	/** Where the text sits across the button (TextAlign): R_HALIGN_CENTER by default. */
	int text_align;
	/** The first character of its text: the icon that may give the button a tint (Rbutton_set_icon_tint). */
	uint32_t icon;
	/** Tint="false": this button keeps its plain look whatever its icon. */
	int no_tint;
	/** While pressed: R_TRUE when the cursor is still over the button. */
	int armed;
	RButtonClickedCallback callback;
	void* user_data;
} rvn_button_t;

static void rvn_button_init(rvn_widget_t* widget) {
	((rvn_button_t*)widget)->style = R_BUTTON_DEFAULT;
	((rvn_button_t*)widget)->text_align = R_HALIGN_CENTER;
}

static rvn_margin_t rvn_button_padding(const rvn_widget_t* widget) {
	float px = rvn_widget_metric(widget, R_METRIC_PADDING_X), py = rvn_widget_metric(widget, R_METRIC_PADDING_Y);
	return rvn_margin(px, py, px, py);
}

static rvn_vec2_t rvn_button_measure(rvn_widget_t* widget) {
	rvn_margin_t padding = rvn_button_padding(widget);
	rvn_vec2_t desired = rvn_vec2(0.0f, 0.0f);
	if (widget->child_count > 0) desired = rvn_widget_measure_slot(widget->children[0]);
	desired.x += padding.l + padding.r;
	desired.y = rvn_maxf(desired.y + padding.t + padding.b, rvn_widget_metric(widget, R_METRIC_CONTROL_HEIGHT));
	return desired;
}

static void rvn_button_arrange(rvn_widget_t* widget) {
	if (widget->child_count > 0 && !rvn_widget_collapsed(widget->children[0])) {
		rvn_margin_t padding = rvn_button_padding(widget);
		/* a button given a width narrower than its content (an icon button, Width="30"): the padding gives way
		   first, so the content stays whole and centered instead of being cut to nothing */
		float need = widget->children[0]->desired.x;
		if (need > widget->rect.w - padding.l - padding.r) {
			padding.l = padding.r = rvn_maxf(0.0f, (widget->rect.w - need) * 0.5f);
		}
		rvn_widget_arrange_slot(widget->children[0], rvn_rect_inset(rvn_rect(0.0f, 0.0f, widget->rect.w, widget->rect.h), padding));
	}
}

/* The states of a button, its style among them (State="Primary", "Flat"). */
static uint32_t rvn_button_states(const rvn_button_t* button, const RPainter* painter, int hovered, int pressed) {
	uint32_t states = rvn_widget_states(&button->base, painter, hovered, pressed);
	if (button->style == R_BUTTON_PRIMARY) states |= RVN_STATE_PRIMARY;
	else if (button->style == R_BUTTON_FLAT) states |= RVN_STATE_FLAT;
	return states;
}

/* The flat look of Raven, as a part: the colors of the three states blend with the springs. */
static void rvn_button_raven_look(const rvn_widget_t* widget, int part, uint32_t states, rvn_part_look_t* look, const void* context) {
	const int hovered = (states & RVN_STATE_HOVERED) != 0, pressed = (states & RVN_STATE_PRESSED) != 0;
	RVN_UNUSED(part);
	RVN_UNUSED(context);
	look->radius = rvn_widget_metric(widget, R_METRIC_CORNER_RADIUS);
	if (states & RVN_STATE_PRIMARY) {
		look->background = rvn_widget_color(widget, pressed ? R_COLOR_ACCENT_PRESSED : hovered ? R_COLOR_ACCENT_HOVERED : R_COLOR_ACCENT);
		if (states & RVN_STATE_DISABLED) look->background = rvn_color_fade(look->background, 0.4f);
		else look->foreground = rvn_widget_color(widget, R_COLOR_ACCENT_TEXT);
	} else if (states & RVN_STATE_FLAT) {
		look->background = pressed ? rvn_widget_color(widget, R_COLOR_CONTROL_PRESSED) :
			hovered ? rvn_widget_color(widget, R_COLOR_CONTROL_HOVERED) : (rvn_widget_color(widget, R_COLOR_CONTROL_HOVERED) & 0x00FFFFFFu);
	} else {
		look->background = rvn_widget_color(widget, pressed ? R_COLOR_CONTROL_PRESSED : hovered ? R_COLOR_CONTROL_HOVERED : R_COLOR_CONTROL);
		look->border = rvn_widget_color(widget, R_COLOR_CONTROL_BORDER);
		look->border_width = rvn_widget_metric(widget, R_METRIC_BORDER_WIDTH);
		if (states & RVN_STATE_DISABLED) {
			look->background = rvn_color_fade(look->background, 0.5f);
			look->border = rvn_color_fade(look->border, 0.5f);
		}
	}
}

/* ---- tints: buttons whose text starts with a given icon get its color (a soft background, the icon and the text) */

#define RVN_BUTTON_TINT_MAX 256
typedef struct rvn_button_tint_t {
	uint32_t codepoint;
	uint32_t dark;
	uint32_t light;
} rvn_button_tint_t;
static rvn_button_tint_t g_rvn_button_tints[RVN_BUTTON_TINT_MAX];
static int g_rvn_button_tint_count;

static const rvn_button_tint_t* rvn_button_tint_of(uint32_t codepoint) {
	int i;
	if (!codepoint) return NULL;
	for (i = 0; i < g_rvn_button_tint_count; i++) {
		if (g_rvn_button_tints[i].codepoint == codepoint) return &g_rvn_button_tints[i];
	}
	return NULL;
}

void Rbutton_set_icon_tint(uint32_t codepoint, uint32_t dark_rgb, uint32_t light_rgb) {
	int i;
	RVN_API_GUARD_VOID();
	if (codepoint == 0) {
		g_rvn_button_tint_count = 0;
		rvn_repaint_all_windows();
		return;
	}
	for (i = 0; i < g_rvn_button_tint_count; i++) {
		if (g_rvn_button_tints[i].codepoint == codepoint) break;
	}
	if (i == g_rvn_button_tint_count) {
		if (g_rvn_button_tint_count >= RVN_BUTTON_TINT_MAX) return;
		g_rvn_button_tint_count++;
	}
	g_rvn_button_tints[i].codepoint = codepoint;
	g_rvn_button_tints[i].dark = dark_rgb & 0xFFFFFFu;
	g_rvn_button_tints[i].light = light_rgb & 0xFFFFFFu;
	rvn_repaint_all_windows();
}

/* Over the surface the look painted: a soft layer of the icon's color, and the content in that color. */
static void rvn_button_paint_tint(rvn_widget_t* widget, RPainter* painter) {
	rvn_button_t* button = (rvn_button_t*)widget;
	const rvn_button_tint_t* tint;
	rvn_color_t color;
	rvn_rect_t rect = rvn_rect(0.0f, 0.0f, widget->rect.w, widget->rect.h);
	int dark, hovered, pressed;
	float alpha;
	if (button->style == R_BUTTON_PRIMARY || button->no_tint) return;
	tint = rvn_button_tint_of(button->icon);
	if (!tint) return;
	dark = rvn_widget_theme(widget)->dark;
	color = rvn_hex(dark ? tint->dark : tint->light, 255);
	hovered = (widget->flags & RVN_WF_HOVERED) && painter->enabled;
	pressed = (widget->flags & RVN_WF_PRESSED) && button->armed;
	alpha = pressed ? 0.34f : hovered ? 0.24f : (dark ? 0.14f : 0.11f);
	if (!painter->enabled) alpha *= 0.5f;
	rvn_paint_box(painter, rect, rvn_control_radius(widget, rect.h), rvn_color_fade(color, alpha), 0.0f, 0);
	if (painter->enabled) painter->text_color = color;
}

static void rvn_button_paint_look(rvn_widget_t* widget, RPainter* painter);

static void rvn_button_paint(rvn_widget_t* widget, RPainter* painter) {
	rvn_button_paint_look(widget, painter);
	rvn_button_paint_tint(widget, painter);
}

static void rvn_button_paint_look(rvn_widget_t* widget, RPainter* painter) {
	rvn_button_t* button = (rvn_button_t*)widget;
	rvn_rect_t rect = rvn_rect(0.0f, 0.0f, widget->rect.w, widget->rect.h);
	float radius = rvn_widget_metric(widget, R_METRIC_CORNER_RADIUS);
	int pressed = (widget->flags & RVN_WF_PRESSED) && button->armed;
	int hovered = (widget->flags & RVN_WF_HOVERED) && painter->enabled;
	uint32_t states = rvn_button_states(button, painter, hovered, pressed);
	rvn_part_look_t look;
	float hover, press;

	/* a button is soft: it flattens under the finger and springs back past its shape */
	hover = rvn_widget_hover(widget, painter, hovered);
	press = rvn_widget_press(widget, painter, pressed);
	rvn_widget_squash(widget, press, rvn_widget_glass(widget) ? 0.13f : 0.09f);

	if (rvn_widget_liquid(widget) && rvn_widget_on_bar(widget) && !rvn_part_styled(widget, RVN_PART_BODY)) {
		/*
		 * macOS 26: the buttons of a bar are capsules of glass (the primary
		 * one tinted with the accent); flat ones only show it while pressed.
		 */
		radius = rect.h * 0.5f;
		if (button->style == R_BUTTON_PRIMARY) {
			rvn_paint_surface(painter, widget, rect, radius, RVN_SURFACE_ACCENT, 0.0f, press);
			if (painter->enabled) painter->text_color = rvn_widget_color(widget, R_COLOR_ACCENT_TEXT);
		} else if (button->style != R_BUTTON_FLAT || press > 0.01f) {
			float opacity = painter->opacity;
			if (button->style == R_BUTTON_FLAT) painter->opacity *= rvn_clampf(press, 0.0f, 1.0f);
			rvn_paint_surface(painter, widget, rect, radius, RVN_SURFACE_CONTROL, 0.0f, press);
			painter->opacity = opacity;
		}
		return;
	}
	if (rvn_widget_family(widget) != RVN_FAMILY_RAVEN) {
		/* the platforms: no squash, the colors fade from state to state; the text follows the look */
		rvn_part_look_eased(widget, RVN_PART_BODY, states, hover, press, rvn_platform_button_look, NULL, &look);
		rvn_paint_part(painter, rect, &look);
		if (rvn_color_a(look.foreground) && painter->enabled) painter->text_color = look.foreground;
		return;
	}

	if (rvn_widget_glass(widget)) {
		/* a capsule of glass that lights up under the pointer */
		float opacity = painter->opacity;
		float lift = rvn_clampf(hover, 0.0f, 1.0f) * 0.6f;
		rect = rvn_rect(-lift, -lift, rect.w + lift * 2.0f, rect.h + lift * 2.0f);
		radius = rvn_control_radius(widget, rect.h);
		if (button->style == R_BUTTON_PRIMARY) {
			rvn_paint_surface(painter, widget, rect, radius, RVN_SURFACE_ACCENT, hover, press);
			if (painter->enabled) painter->text_color = rvn_widget_color(widget, R_COLOR_ACCENT_TEXT);
		} else if (button->style == R_BUTTON_FLAT) {
			/* flat buttons only show their glass while they are used */
			float shown = rvn_clampf(rvn_maxf(hover, press), 0.0f, 1.0f);
			if (shown > 0.01f) {
				painter->opacity *= shown;
				rvn_paint_surface(painter, widget, rect, radius, RVN_SURFACE_CONTROL, hover, press);
				painter->opacity = opacity;
			}
		} else {
			rvn_paint_surface(painter, widget, rect, radius, RVN_SURFACE_CONTROL, hover, press);
		}
		return;
	}

	/* flat themes: the colors of the three states blend with the same springs */
	rvn_part_look_eased(widget, RVN_PART_BODY, states, hover, press, rvn_button_raven_look, NULL, &look);
	rvn_paint_part(painter, rect, &look);
	/* the content of a primary button is drawn in the accent text color (or the one a style gives) */
	if (rvn_color_a(look.foreground) && painter->enabled) painter->text_color = look.foreground;
	RVN_UNUSED(radius);
}

static void rvn_button_paint_overlay(rvn_widget_t* widget, RPainter* painter) {
	if (rvn_widget_liquid(widget) && rvn_widget_on_bar(widget)) {
		rvn_paint_focus(widget, painter, widget->rect.h * 0.5f);
		return;
	}
	rvn_paint_focus(widget, painter, rvn_control_radius(widget, widget->rect.h));
}

static void rvn_button_click(rvn_widget_t* widget) {
	rvn_button_t* button = (rvn_button_t*)widget;
	/* the release throws the button past its shape: it wobbles once before settling (not on the platforms) */
	if (rvn_widget_springy(widget)) rvn_spring_kick(&widget->press, -11.0f);
	if (button->callback) button->callback(widget->id, button->user_data);
	if (rvn_widget_alive(widget)) rvn_widget_fire_action(widget);
}

static int rvn_button_event(rvn_widget_t* widget, const REvent* event) {
	rvn_button_t* button = (rvn_button_t*)widget;
	int inside = event->local_x >= 0.0f && event->local_y >= 0.0f &&
		event->local_x < widget->rect.w && event->local_y < widget->rect.h;

	switch (event->type) {
		case R_EVENT_MOUSE_DOWN:
			if (event->button != R_MOUSE_LEFT) return R_FALSE;
			widget->flags |= RVN_WF_PRESSED;
			button->armed = R_TRUE;
			rvn_widget_capture_mouse(widget);
			rvn_widget_invalidate_paint(widget);
			return R_TRUE;
		case R_EVENT_MOUSE_MOVE:
			if (!(widget->flags & RVN_WF_PRESSED)) return R_FALSE;
			if (button->armed != inside) {
				button->armed = inside;
				rvn_widget_invalidate_paint(widget);
			}
			return R_TRUE;
		case R_EVENT_MOUSE_UP:
			if (event->button != R_MOUSE_LEFT || !(widget->flags & RVN_WF_PRESSED)) return R_FALSE;
			widget->flags &= ~RVN_WF_PRESSED;
			rvn_widget_release_mouse(widget);
			rvn_widget_invalidate_paint(widget);
			/* a click is a press and a release on the button */
			if (inside) rvn_button_click(widget);
			return R_TRUE;
		case R_EVENT_KEY_DOWN:
			if (!(widget->flags & RVN_WF_FOCUSED) || event->repeat) return R_FALSE;
			if (event->key == R_KEY_ENTER || event->key == R_KEY_KP_ENTER || event->key == R_KEY_SPACE) {
				rvn_button_click(widget);
				return R_TRUE;
			}
			return R_FALSE;
		default:
			return R_FALSE;
	}
}

static void rvn_button_set_text(rvn_widget_t* widget, const char* text) {
	rvn_widget_t* label;
	{
		const char* at = text ? text : "";
		((rvn_button_t*)widget)->icon = *at ? rvn_utf8_decode(&at, at + strlen(at)) : 0;
	}
	/* reuse the label when the content already is one */
	if (widget->child_count > 0 && widget->children[0]->cls->type == R_WIDGET_LABEL) {
		rvn_widget_set_attribute(widget->children[0], "Text", text ? text : "");
		return;
	}
	label = rvn_widget_create(R_WIDGET_LABEL);
	if (!label) return;
	rvn_widget_set_attribute(label, "Text", text ? text : "");
	label->slot.halign = ((rvn_button_t*)widget)->text_align;
	label->slot.valign = R_VALIGN_CENTER;
	rvn_widget_add_child(widget, label, -1);
}

static int rvn_button_parse_style(const char* value, RButtonStyle* style) {
	if (rvn_stricmp(value, "Default") == 0) *style = R_BUTTON_DEFAULT;
	else if (rvn_stricmp(value, "Primary") == 0) *style = R_BUTTON_PRIMARY;
	else if (rvn_stricmp(value, "Flat") == 0) *style = R_BUTTON_FLAT;
	else return R_FALSE;
	return R_TRUE;
}

static int rvn_button_set_attribute(rvn_widget_t* widget, const char* name, const char* value) {
	rvn_button_t* button = (rvn_button_t*)widget;
	if (RVN_ATTR("Text")) {
		rvn_button_set_text(widget, value);
		return R_TRUE;
	}
	if (RVN_ATTR("Tint")) {
		int on;
		if (!rvn_parse_bool(value, &on)) return R_FALSE;
		button->no_tint = !on;
		rvn_widget_invalidate_paint(widget);
		return R_TRUE;
	}
	if (RVN_ATTR("TextAlign")) {
		/* Left / Center / Right: the text of the button (its label), e.g. the rows of a list made of buttons */
		if (rvn_stricmp(value, "Left") == 0) button->text_align = R_HALIGN_LEFT;
		else if (rvn_stricmp(value, "Center") == 0) button->text_align = R_HALIGN_CENTER;
		else if (rvn_stricmp(value, "Right") == 0) button->text_align = R_HALIGN_RIGHT;
		else return R_FALSE;
		if (widget->child_count > 0 && widget->children[0]->cls->type == R_WIDGET_LABEL) {
			widget->children[0]->slot.halign = button->text_align;
			rvn_widget_invalidate_layout(widget);
		}
		return R_TRUE;
	}
	if (RVN_ATTR("Style")) {
		if (!rvn_button_parse_style(value, &button->style)) return R_FALSE;
		rvn_widget_invalidate_paint(widget);
		return R_TRUE;
	}
	return R_FALSE;
}

const rvn_widget_class_t rvn_class_button = {
	.type = R_WIDGET_BUTTON,
	.name = "Button",
	.size = sizeof(rvn_button_t),
	.flags = RVN_CF_SINGLE_CHILD | RVN_CF_FOCUSABLE | RVN_CF_SURFACE,
	.init = rvn_button_init,
	.measure = rvn_button_measure,
	.arrange = rvn_button_arrange,
	.paint = rvn_button_paint,
	.paint_overlay = rvn_button_paint_overlay,
	.event = rvn_button_event,
	.set_attribute = rvn_button_set_attribute
};

Rid Rbutton_create(const char* text) {
	rvn_widget_t* widget;
	RVN_API_GUARD(R_INVALID_ID);
	widget = rvn_widget_create(R_WIDGET_BUTTON);
	if (!widget) return R_INVALID_ID;
	if (text) rvn_button_set_text(widget, text);
	return widget->id;
}

void Rbutton_set_text(Rid id, const char* text) {
	RVN_WIDGET_VOID(widget, id, R_WIDGET_BUTTON);
	rvn_button_set_text(widget, text);
}

void Rbutton_set_style(Rid id, RButtonStyle style) {
	RVN_WIDGET_VOID(widget, id, R_WIDGET_BUTTON);
	if (style < R_BUTTON_DEFAULT || style > R_BUTTON_FLAT) {
		rvn_error(R_ERROR_INVALID_ENUM, R_SEVERITY_ERROR, "Rbutton_set_style: invalid style");
		return;
	}
	((rvn_button_t*)widget)->style = style;
	rvn_widget_invalidate_paint(widget);
}

void Rbutton_set_clicked_callback(Rid id, RButtonClickedCallback callback, void* user_data) {
	RVN_WIDGET_VOID(widget, id, R_WIDGET_BUTTON);
	((rvn_button_t*)widget)->callback = callback;
	((rvn_button_t*)widget)->user_data = user_data;
}
