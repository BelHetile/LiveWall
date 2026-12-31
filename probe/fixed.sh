#!/bin/bash
# All steps of an ordinary user with the present tree.
bash probe/make.sh || exit 1
full=fixed short= bash probe/user.sh
