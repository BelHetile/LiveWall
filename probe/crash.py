"""crash.py <n>: where LiveWall fell, from the last n crash reports of macOS."""
import glob, json, os, sys

wanted = int(sys.argv[1]) if len(sys.argv) > 1 else 5
folder = os.path.expanduser("~/Library/Logs/DiagnosticReports")
reports = sorted(glob.glob(f"{folder}/LiveWall*.ips"), key=os.path.getmtime)
print(f"crash reports: {len(reports)}")
for path in reports[-wanted:]:
    try:
        body = json.loads(open(path, encoding="utf-8").read().split("\n", 1)[1])
    except Exception as error:
        print(os.path.basename(path), "not read:", error); continue
    images = [image.get("name", "?") for image in body.get("usedImages", [])]
    exception, end = body.get("exception", {}), body.get("termination", {})
    print(f"\n--- {os.path.basename(path)}: {exception.get('type')} {exception.get('signal')} {end.get('indicator', '')}; {json.dumps(body.get('asi', {}))[:400]}")
    thread = body["threads"][body.get("faultingThread", 0)]
    print(f"thread {body.get('faultingThread')} {thread.get('name', '')} {thread.get('queue', '')}")
    for frame in thread.get("frames", [])[:45]:
        where = f" {frame.get('sourceFile')}:{frame.get('sourceLine')}" if frame.get("sourceFile") else ""
        print(f"   {images[frame['imageIndex']]:24} {frame.get('symbol', hex(frame.get('imageOffset', 0)))[:150]}{where}")
