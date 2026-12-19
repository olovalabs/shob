import { lstatSync, readSync } from "node:fs";
import { renderPdfPage } from "@shob/natives";

// Only the desktop host's private snapshot is addressable. No tool paths, browser or CLI fallback.
export async function pdfPage(): Promise<void> {
	const request = Buffer.alloc(5);
	let length = 0;
	while (length < request.length) {
		const n = readSync(0, request, length, request.length - length, null);
		if (!n) break;
		length += n;
	}
	const page = request.readUInt32BE();
	if (length !== 4 || page === 0) throw new Error("Invalid PDF page request");
	const file = "document.pdf";
	const stat = lstatSync(file);
	if (!stat.isFile() || stat.size < 5 || stat.size > 32 * 1024 * 1024) throw new Error("Invalid PDF snapshot");
	const { png, pageCount } = await renderPdfPage(file, page, 1280);
	if (pageCount < page || png.length > 8 * 1024 * 1024) throw new Error("Invalid page image");
	request.writeUInt32BE(pageCount);
	process.stdout.write(request.subarray(0, 4));
	process.stdout.write(png);
}
