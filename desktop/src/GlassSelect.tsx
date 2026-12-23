import { Children, isValidElement, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ReactElement, ReactNode } from "react";
import { createPortal } from "react-dom";

/**
 * A dropdown that takes the same props and <option>/<optgroup> children as
 * a <select>. On touch screens (iPhone, iPad) it's a glass capsule opening
 * a glass menu (iOS's plain list doesn't match the app); elsewhere it stays
 * the native <select>.
 */

type Props = {
  value: string | number;
  onChange: (event: { target: { value: string } }) => void;
  children: ReactNode;
  className?: string;
  id?: string;
  title?: string;
  "aria-label"?: string;
  disabled?: boolean;
};

type Item =
  | { kind: "option"; value: string; label: string; disabled: boolean }
  | { kind: "group"; label: string };

const TOUCH = typeof window !== "undefined" && window.matchMedia("(pointer: coarse)").matches;

function text(node: ReactNode): string {
  let out = "";
  Children.forEach(node, (child) => {
    if (typeof child === "string" || typeof child === "number") out += child;
    else if (isValidElement<{ children?: ReactNode }>(child)) out += text(child.props.children);
  });
  return out;
}

function items(children: ReactNode, groupDisabled = false, out: Item[] = []): Item[] {
  Children.forEach(children, (child) => {
    if (!isValidElement(child)) return;
    const element = child as ReactElement<{ value?: string | number; label?: string; disabled?: boolean; children?: ReactNode }>;
    if (element.type === "option") {
      out.push({
        kind: "option",
        value: String(element.props.value ?? text(element.props.children)),
        label: text(element.props.children),
        disabled: groupDisabled || !!element.props.disabled,
      });
    } else if (element.type === "optgroup") {
      out.push({ kind: "group", label: element.props.label ?? "" });
      items(element.props.children, !!element.props.disabled, out);
    } else {
      // A fragment around options.
      items(element.props.children, groupDisabled, out);
    }
  });
  return out;
}

export default function GlassSelect(props: Props) {
  const { value, onChange, children, className = "", id, title, disabled } = props;
  const [open, setOpen] = useState(false);
  const buttonRef = useRef<HTMLButtonElement>(null);

  if (!TOUCH) {
    return (
      <select
        id={id}
        className={className}
        value={value}
        title={title}
        aria-label={props["aria-label"]}
        disabled={disabled}
        onChange={(event) => onChange({ target: { value: event.target.value } })}
      >
        {children}
      </select>
    );
  }

  const list = items(children);
  const current = list.find((item) => item.kind === "option" && item.value === String(value));

  return (
    <>
      <button
        ref={buttonRef}
        type="button"
        id={id}
        className={`glass-select ${className}`}
        title={title}
        aria-label={props["aria-label"]}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => setOpen(true)}
      >
        <span className="glass-select-value">{current?.label ?? ""}</span>
        <span className="glass-select-chevron" aria-hidden>
          ⌄
        </span>
      </button>
      {open &&
        buttonRef.current &&
        createPortal(
          <Menu
            anchor={buttonRef.current}
            list={list}
            value={String(value)}
            onPick={(next) => {
              setOpen(false);
              if (next !== String(value)) onChange({ target: { value: next } });
            }}
            onClose={() => setOpen(false)}
          />,
          document.body,
        )}
    </>
  );
}

function Menu({
  anchor,
  list,
  value,
  onPick,
  onClose,
}: {
  anchor: HTMLElement;
  list: Item[];
  value: string;
  onPick: (value: string) => void;
  onClose: () => void;
}) {
  const menuRef = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<React.CSSProperties>({ visibility: "hidden" });

  // Beside the capsule: below it, or above if there's more room there;
  // never past the screen's edges.
  useLayoutEffect(() => {
    const menu = menuRef.current;
    if (!menu) return;
    const box = anchor.getBoundingClientRect();
    const view = window.visualViewport;
    const height = view?.height ?? window.innerHeight;
    const width = window.innerWidth;
    const margin = 12;
    const below = height - box.bottom - margin;
    const above = box.top - margin - 44;
    const up = below < 220 && above > below;
    const room = Math.max(160, (up ? above : below) - 8);
    const menuWidth = Math.min(Math.max(box.width, 200), width - margin * 2);
    const left = Math.min(Math.max(margin, box.left), width - margin - menuWidth);
    setPlace({
      left,
      width: menuWidth,
      maxHeight: Math.min(room, 420),
      ...(up ? { bottom: height - box.top + 8, transformOrigin: "bottom left" } : { top: box.bottom + 8, transformOrigin: "top left" }),
    });
    menu.querySelector<HTMLElement>(".glass-menu-item.on")?.scrollIntoView({ block: "center" });
  }, [anchor]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => event.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  return (
    <div
      className="glass-menu-backdrop"
      // On the tap's click, not its touch-down: closing on touch-down let
      // the same tap reach the dropdown under it and open the menu again.
      // (Tapping the dropdown again closes it, as iOS's does.)
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div ref={menuRef} className="glass-menu" role="listbox" style={place}>
        {list.map((item, index) =>
          item.kind === "group" ? (
            <div key={`g${index}`} className="glass-menu-group">
              {item.label}
            </div>
          ) : (
            <button
              key={`o${index}`}
              type="button"
              role="option"
              aria-selected={item.value === value}
              disabled={item.disabled}
              className={`glass-menu-item${item.value === value ? " on" : ""}`}
              onClick={() => onPick(item.value)}
            >
              <span className="glass-menu-check" aria-hidden>
                {item.value === value ? "✓" : ""}
              </span>
              <span className="glass-menu-label">{item.label}</span>
            </button>
          ),
        )}
      </div>
    </div>
  );
}
