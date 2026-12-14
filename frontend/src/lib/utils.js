import { clsx } from "clsx";
import { twMerge } from "tailwind-merge";

export function cn(...inputs) {
  return twMerge(clsx(inputs));
}

export function formatTs(value) {
  if (!value) return "-";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString();
}

export function shortPath(value) {
  if (!value) return "-";
  const parts = String(value).replaceAll("\\", "/").split("/");
  return parts.slice(-3).join("/");
}
