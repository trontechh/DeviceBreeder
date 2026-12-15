import { GlassInput } from "@/components/liquid-glass/glass-input";
import { cn } from "@/lib/utils";

export function Input({ className, type = "text", placeholder, value, ...props }) {
  return <GlassInput type={type} clearable={type !== "number"} placeholder={placeholder} aria-label={placeholder}
    className={cn("min-w-0 w-full db-input", className)} size="sm" value={value == null ? undefined : String(value)} {...props} />;
}
