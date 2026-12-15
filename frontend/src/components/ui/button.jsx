import { GlassButton } from "@/components/liquid-glass/glass-button";
import { cn } from "@/lib/utils";

const tones = {
  default: "bg-sky-500 text-white",
  accent: "bg-teal-300 text-slate-950",
  secondary: "bg-slate-600/55 text-slate-100",
  destructive: "bg-rose-900/65 text-rose-100",
  ghost: "bg-white/5 text-white",
};

export function Button({ className, variant = "default", fullWidth, children, ...props }) {
  return (
    <GlassButton material="tinted" size="sm" pull={false} className={cn(
      "db-action", tones[variant], fullWidth && "w-full", className
    )} {...props}>
      <span className="flex items-center justify-center gap-1.5">{children}</span>
    </GlassButton>
  );
}
