"""Operate the actual dashboard and terminal, without posting API requests."""

import json
import os
import re
import subprocess
import tempfile
import time
from pathlib import Path

from observe import check, cli, guest

vm = os.environ["KAIEN_TEST_VM"]
out = Path("evidence")


def web(js):
    with tempfile.NamedTemporaryFile(mode="w", dir=".", suffix=".js") as f:
        f.write("async page=>{" + js + '; return "STEP_OK"}')
        f.flush()
        result = subprocess.run(
            ["playwright-cli", "-s=" + vm, "run-code", "--filename=" + f.name],
            check=False,
            capture_output=True,
            text=True,
            timeout=90,
        )
        check(
            result.returncode == 0
            and '"STEP_OK"' in result.stdout.split("### Ran")[0]
            and "### Error" not in result.stdout
        )


web(
    'await page.locator("#password").fill('
    + json.dumps(Path("pw").read_text())
    + ');await page.getByRole("button",{name:"Sign in"}).click();await page.getByText("Create app",{exact:true}).waitFor()'
)
web("""await page.getByText("Create app",{exact:true}).click();
await page.locator("select").filter({has:page.locator("option",{hasText:"Standalone Score image"})}).selectOption({label:"Standalone Score image"});
await page.locator("input[type=file]").first().setInputFiles("web.yaml");
await page.getByText("Review changes",{exact:true}).click();
await page.getByText("web-accept.localhost",{exact:true}).first().waitFor();
await page.getByText("nginx:alpine",{exact:true}).first().waitFor();
await page.screenshot({path:"evidence/web-plan.png",fullPage:true});
await page.getByText("Publish app",{exact:true}).click()""")
web("""await page.getByText("Your app is live",{exact:true}).waitFor({timeout:60000});
await page.screenshot({path:"evidence/web-published.png",fullPage:true});
await page.getByText("View receipt",{exact:true}).click();
await page.getByText("Verify signature",{exact:true}).click();
await page.getByText("Signature verified",{exact:true}).waitFor();
await page.screenshot({path:"evidence/web-verified.png",fullPage:true})""")
[r] = cli("receipts", "web-accept")
web(
    'if(!(await page.locator("main").innerText()).includes("'
    + r["id"]
    + '"))throw Error("wrong receipt")'
)
print("Web verified", r["id"], flush=True)
guest('sudo tmux new-session -d -s accept -x 132 -y 40 "cd / && kaien tui"')


def tui(keys, marker, name):
    if keys:
        guest("sudo tmux send-keys -t accept " + keys)
    for _ in range(90):
        time.sleep(0.5)
        screen = guest("sudo tmux capture-pane -pt accept")
        (out / ("tui-" + name + ".txt")).write_text(screen + "\n")
        if marker in " ".join(screen.split()):
            return screen
    raise RuntimeError("Missing " + marker)


tui("", "v0.10.0", "start")
tui("D f", "Local score.yaml path", "choose")
tui("/tmp/tui.yaml Enter", "Enter Review changes", "edit")
check("nginx:alpine" in tui("Enter", "tui-accept.localhost", "plan"))
tui("a", "Type yes", "confirm")
screen = tui("yes Enter", "Verified receipt", "published")
rid = re.search(r"Verified receipt ([a-f0-9-]{36})", screen)[1]
tui("3", rid, "receipt")
tui("v " + rid + " Enter", "Verified receipt " + rid, "verified")
check(rid in tui("2", "Deployment Success", "history"))
guest("sudo tmux send-keys -t accept q")
print("TUI verified", rid, flush=True)
