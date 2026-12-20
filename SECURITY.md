# Security Policy

## Reporting a vulnerability

Please do not report security problems in public issues, pull requests or discussions.

Report them privately by email instead, to [aram@poor.dev](mailto:aram@poor.dev).

Please include:

- the Zellij version (`zellij --version`) and your operating system
- who the attacker is, what they control, and what they gain that they could not already do
- steps to reproduce which you have followed yourself

## Before you report

These are not vulnerabilities on their own:

- anything that needs the attacker to already run commands as your user, or edit your configuration, layouts or plugin files
- code that looks risky, without a way to reach it from outside
- a crash or a slowdown that only you can cause in your own session

## Reports written by AI tools

You may use AI tools to help you look for problems. You may not send us their output without understanding and checking it yourself.

Before you report something an AI tool found:

- reproduce it yourself and include the steps you followed
- be able to explain in your own words why it is a vulnerability
- say that you used an AI tool, and which one

Reports that read like unchecked tool output, cannot be reproduced, or describe intended behaviour will be closed without a detailed reply. Accounts that send them repeatedly will be blocked.
