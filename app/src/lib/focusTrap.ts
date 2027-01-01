/** What Tab can land on inside a dialog. */
const FOCUSABLE =
	'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** Move focus to a dialog's first control, or to the dialog itself when it has none. */
export function focusFirst(dialog: HTMLElement | null): void {
	(dialog?.querySelector<HTMLElement>(FOCUSABLE) ?? dialog)?.focus();
}

/** Keep a Tab press inside a dialog, wrapping at both ends. */
export function trapTab(event: KeyboardEvent, dialog: HTMLElement | null): void {
	event.stopPropagation();
	event.stopImmediatePropagation();
	const focusable = dialog ? Array.from(dialog.querySelectorAll<HTMLElement>(FOCUSABLE)) : [];
	if (focusable.length === 0) {
		event.preventDefault();
		dialog?.focus();
		return;
	}
	const first = focusable[0];
	const last = focusable[focusable.length - 1];
	const active = document.activeElement;
	const edge = event.shiftKey ? first : last;
	if (!dialog?.contains(active) || active === edge) {
		event.preventDefault();
		(event.shiftKey ? last : first).focus();
	}
}
