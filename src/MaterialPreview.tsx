import { Fragment, useLayoutEffect, useRef, useState } from "react";
import type { PngPreview } from "./lib/ipc";
import { libraryError, materialThumbnail, type Preview } from "./lib/library";

export function PngThumbnail({ image }: { image: PngPreview }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  useLayoutEffect(() => {
    canvas.current?.getContext("2d")?.putImageData(
      new ImageData(new Uint8ClampedArray(image.rgba), image.width, image.height), 0, 0,
    );
  }, [image]);
  return <figure className="png-preview">
    <canvas ref={canvas} width={image.width} height={image.height} role="img" aria-label="PNG 缩略图" />
    <figcaption>PNG · {image.sourceWidth} × {image.sourceHeight} 像素</figcaption>
  </figure>;
}

export function MaterialImage({ revision, id }: { revision: string; id: string }) {
  const [state, setState] = useState<PngPreview | string>("正在读取图片…");
  useLayoutEffect(() => {
    let current = true;
    setState("正在读取图片…");
    void materialThumbnail(revision, id).then(
      image => { if (current) setState(image); },
      error => { if (current) setState(libraryError(error, true)); },
    );
    return () => { current = false; };
  }, [revision, id]);
  return typeof state === "string" ? <p role="status">{state}</p> : <PngThumbnail image={state} />;
}

export function MaterialPreview({ revision, preview }: { revision: string; preview: Preview }) {
  const { text, images } = preview;
  const [selected, setSelected] = useState<number | null>(null);
  if (!images.length) return <pre className="preview-body" tabIndex={0} aria-label="Markdown 预览">{text}</pre>;
  let end = 0;
  return <div className="preview-body material-preview" tabIndex={0} aria-label="图文预览">
    {images.map(({ offset, item_id }, i) => {
      const prefix = text.slice(end, offset);
      end = text.indexOf("]", offset) + 1;
      return <Fragment key={offset}>{prefix}<button type="button" aria-expanded={selected === i}
        onClick={() => setSelected(selected === i ? null : i)}>{selected === i ? "收起" : "查看"}{text.slice(offset + 1, end - 1)}</button>
        {selected === i && <MaterialImage revision={revision} id={item_id} />}</Fragment>;
    })}
    {text.slice(end)}
  </div>;
}

export function ImageHint() {
  return <p className="library-hint">点击图片位置查看缩略图。图文交付使用预览对应的单帧 PNG，去除附加帧和元数据。复制时提供 HTML 和纯文本，部分应用只显示文字和图片编号。导出 HTML 可离线查看完整图文。含图片的集合无法授权给 CLI 或 MCP。</p>;
}
