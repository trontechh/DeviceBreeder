import { Cpu } from "lucide-react";

export function WaitingBoard() {
  return (
    <svg aria-hidden="true" viewBox="0 0 386 136" width="386" className="max-w-full">
      <defs>
        <linearGradient id="chip" x2="1" y2="1">
          <stop stopColor="#355674" /><stop offset="1" stopColor="#101a32" />
        </linearGradient>
        <linearGradient id="trace">
          <stop stopColor="#58c4fd" stopOpacity="0" /><stop offset="1" stopColor="#6bdfda" />
        </linearGradient>
        <radialGradient id="halo">
          <stop stopColor="#53dcca" stopOpacity=".28" /><stop offset="1" stopColor="#4ebaff" stopOpacity="0"/>
        </radialGradient>
      </defs>
      <ellipse cx="193" cy="68" rx="127" ry="68" fill="url(#halo)" />
      {[0, 1].map(side => <g key={side} transform={side ? "translate(386,0) scale(-1,1)" : ""}>
        <path fill="none" stroke="url(#trace)" strokeWidth="1.5"
          d="M0 68H158 M45 40H102L120 58H158 M72 22H117L143 48H158 M20 98H89L109 78H158 M69 115H102L129 88H158" />
        {[[80,68], [72,22], [102,40], [89,98], [69,115]].map(([x,y]) =>
          <circle key={y} cx={x} cy={y} r="2.7" fill="#8eece2" />)}
      </g>)}
      <g transform="translate(193 68)">
        {[0,90,180,270].map(angle => <g key={angle} transform={"rotate(" + angle + ")"}>
          {[-20,-10,0,10,20].map(x => <rect key={x} x={x-2.5} y="-43" height="12" width="5" rx="2" fill="#87bcca"/>)}
        </g>)}
        <rect x="-34" y="-34" width="68" height="68" rx="10" stroke="#99e3e3" fill="url(#chip)" />
        <rect x="-25" y="-25" width="50" height="50" rx="6" stroke="#679cb0" fill="#0b1c31" />
        <Cpu x="-15" y="-15" width="30" height="30" stroke="#80e5d8" strokeWidth="1.4" />
      </g>
    </svg>
  );
}
