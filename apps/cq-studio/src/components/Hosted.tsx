import { useCallback, useState } from "react";

/**
 * An element that outlives the layouts: portal content into it, and put `<Hosted>` wherever
 * the current layout shows it. It moves; what is inside is not mounted again.
 */
export function useHostNode(): HTMLDivElement {
  const [node] = useState(() => {
    const el = document.createElement("div");
    el.className = "hosted";
    return el;
  });
  return node;
}

export default function Hosted({ node }: { node: HTMLDivElement }) {
  const attach = useCallback(
    (slot: HTMLDivElement | null) => {
      slot?.appendChild(node);
    },
    [node],
  );
  return <div className="hosted" ref={attach} />;
}
