import cpal


def main() -> None:
    print("available_hosts:", cpal.available_hosts())

    host = cpal.default_host()
    print("default_host:", host.id())

    for device in host.devices():
        desc = device.description()
        print("-", desc["name"], "|", desc["direction"], "|", device.id())


if __name__ == "__main__":
    main()

