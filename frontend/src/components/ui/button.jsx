import React from "react";
import { cva } from "class-variance-authority";
import { cn } from "@/lib/utils";

const buttonVariants = cva(
  "inline-flex max-w-full items-center justify-center gap-1.5 break-words rounded-md px-3 py-2 text-center text-[11px] font-semibold leading-tight transition-[transform,background-color,color,border-color,box-shadow] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50 min-h-9",
  {
    variants: {
      variant: {
        default: "border border-sky-400/40 bg-sky-500 text-white shadow-sm hover:bg-sky-400 active:bg-sky-500/90",
        secondary: "border border-slate-500/45 bg-slate-700/85 text-slate-100 shadow-sm hover:bg-slate-600/90 active:bg-slate-700",
        accent: "border border-emerald-400/45 bg-emerald-500 text-emerald-950 shadow-sm hover:bg-emerald-400 active:bg-emerald-500/90",
        destructive: "border border-rose-500/50 bg-rose-600 text-rose-50 shadow-sm hover:bg-rose-500 active:bg-rose-600/90",
        ghost: "border border-transparent text-foreground hover:bg-muted/50",
      },
      fullWidth: {
        true: "w-full",
        false: "",
      },
    },
    defaultVariants: {
      variant: "default",
      fullWidth: false,
    },
  }
);

const Button = React.forwardRef(({ className, variant, fullWidth, ...props }, ref) => (
  <button ref={ref} className={cn(buttonVariants({ variant, fullWidth }), className)} {...props} />
));
Button.displayName = "Button";

export { Button, buttonVariants };
