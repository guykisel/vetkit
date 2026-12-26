"""Scoped environment for local Git fixtures, including commands run by the code under test."""

import os
from unittest.mock import patch


def isolated_git():
    # Hook variables can redirect even a command with a temporary cwd to the caller's index.
    env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    env.update(
        GIT_CONFIG_NOSYSTEM="1",
        GIT_CONFIG_GLOBAL=os.devnull,
        GIT_ALLOW_PROTOCOL="file",
        GIT_TERMINAL_PROMPT="0",
    )
    return patch.dict(os.environ, env, clear=True)
