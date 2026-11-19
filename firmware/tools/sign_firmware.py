# PlatformIO post-build step for the bot builds: writes firmware.signed.bin
# next to firmware.bin, for the staging build's over-the-air update
# (tools/ota_push.py). Without the signing key it only says so: USB uploads
# don't need it.
Import("env")  # noqa: F821 (PlatformIO's SCons)

import os
import subprocess


def sign(source, target, env):
    image = str(target[0])
    key = os.environ.get("OMNIBOT_OTA_KEY", os.path.expanduser("~/.config/omnibot/ota_signing_key.pem"))
    if not os.path.exists(key):
        print(f"ota: no signing key at {key}: no signed image (tools/ota_sign.py keygen makes one)")
        return
    tool = os.path.join(env.subst("$PROJECT_DIR"), "tools", "ota_sign.py")
    out = os.path.splitext(image)[0] + ".signed.bin"
    subprocess.check_call([env.subst("$PYTHONEXE"), tool, "sign", "--key", key, image, out])


env.AddPostAction("$BUILD_DIR/${PROGNAME}.bin", sign)  # noqa: F821
