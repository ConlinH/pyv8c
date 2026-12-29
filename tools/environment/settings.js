async () => {
    const battery = await navigator.getBattery();
    const connection = navigator.connection;
    return {
        navigator: {
            user_agent: navigator.userAgent,
            app_version: navigator.appVersion,
            vendor: navigator.vendor,
            platform: navigator.platform,
            webdriver: navigator.webdriver,
            on_line: navigator.onLine,
            language: navigator.language,
            languages: [...navigator.languages],
            hardware_concurrency: navigator.hardwareConcurrency,
            device_memory: navigator.deviceMemory,
            max_touch_points: navigator.maxTouchPoints,
            connection: {
                effective_type: connection.effectiveType,
                rtt: connection.rtt,
                downlink: connection.downlink,
                save_data: connection.saveData,
            },
            battery: {
                charging: battery.charging,
                charging_time: Number.isFinite(battery.chargingTime) ? battery.chargingTime : null,
                discharging_time: Number.isFinite(battery.dischargingTime) ? battery.dischargingTime : null,
                level: battery.level,
            },
            plugins: Array.from(navigator.plugins, plugin => ({
                name: plugin.name,
                filename: plugin.filename,
                description: plugin.description,
                mime_types: Array.from(plugin, mime => ({
                    type: mime.type,
                    suffixes: mime.suffixes,
                    description: mime.description,
                })),
            })),
        },
        window: {
            inner_width: innerWidth,
            inner_height: innerHeight,
            outer_width: outerWidth,
            outer_height: outerHeight,
            device_pixel_ratio: devicePixelRatio,
        },
        screen: {
            width: screen.width,
            height: screen.height,
            avail_width: screen.availWidth,
            avail_height: screen.availHeight,
            color_depth: screen.colorDepth,
            pixel_depth: screen.pixelDepth,
        },
        intl: {
            timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
        },
    };
}
