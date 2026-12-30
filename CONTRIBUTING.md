# Contributing to Dialog

Bug reports, ideas and pull requests are welcome, and are answered as time allows.

## Bugs

Open an [issue](https://github.com/DialogPM/dialog.app/issues) with what you did, what happened and what you
expected, the version of the app, the phone and its Android or iOS version. Leave out account numbers, recovery phrases, keys and
messages.

## Security problems

Do not open a public issue. Write to [info@dialog.pm](mailto:info@dialog.pm) with the steps to
reproduce the problem, and give us time to fix it before you publish it.

## Build and test

The requirements and the build are in the [README](README.md#build) and in
[mobile/README.md](mobile/README.md).

```bash
cd mobile
flutter pub get
flutter run
```

Before you open a pull request:

```bash
(cd mobile && flutter analyze && flutter test)
cargo test --locked -p chat-core --lib      # the core's unit tests
```

The end-to-end tests in `crates/chat-core/tests` need a running Dialog server.

## Pull requests

Keep a pull request to one change and say why it is needed. For something large, open an issue
first, so that the work is not done in vain.

`crates/chat-core` is the same code in several Dialog repositories. A change to it is needed in only one
of them; say in the pull request which app you tested it with.

## Contributor License Agreement

Before a first pull request is merged, everyone who wrote part of it signs the
[Contributor License Agreement](CLA.md). You keep the copyright in your work; you allow the owner of
Dialog to use it and to license it to others under any licence, including proprietary ones.

To sign, read it and post this exact sentence as a comment on your pull request:

```
I have read the CLA Document and I hereby sign the CLA
```

The check named `CLA` then passes. You sign once in each repository, and again only if the agreement
changes. The commits must carry an e-mail address linked to your GitHub account. If part of the
work is not yours, name its source and licence in the pull request.
