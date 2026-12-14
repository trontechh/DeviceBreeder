import React from "react";
import { cva } from "class-variance-authority";
import { cn } from "@/lib/utils";

const badgeVariants = cva(
  "inline-flex items-center rounded-full border px-2.5 py-0.5 text-[11px] font-medium transition-colors",
  {
    variants: {
      variant: {
        default: "border-border bg-muted/30 text-foreground",
        secondary: "border-border bg-secondary text-secondary-foreground",
        success: "border-emerald-600/35 bg-emerald-600/20 text-emerald-300",
        warning: "border-amber-500/35 bg-amber-500/20 text-amber-200",
        destructive: "border-rose-600/35 bg-rose-600/20 text-rose-200",
        info: "border-blue-600/35 bg-blue-600/20 text-blue-200",
      },
    },
    defaultVariants: {
      variant: "default",
    },
  }
);

function Badge({ className, variant, ...props }) {
  return <div className={cn(badgeVariants({ variant }), className)} {...props} />;
}

export { Badge, badgeVariants };
