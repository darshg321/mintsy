# Runs at every start of the Pico: eyes on the display, and a few words for the prompt.
from machine import ADC, I2C, Pin, Timer
import framebuf

buffer = bytearray(1025)
buffer[0] = 0x40
screen = framebuf.FrameBuffer(memoryview(buffer)[1:], 128, 64, framebuf.MONO_VLSB)
i2c = I2C(0, sda=Pin(4), scl=Pin(5), freq=400_000)
i2c.writeto(0x3C, bytes([0, 0xAE, 0xD5, 0x80, 0xA8, 0x3F, 0xD3, 0, 0x40, 0x8D, 0x14, 0x20, 0, 0xA1, 0xC8,
                         0xDA, 0x12, 0x81, 0xCF, 0xD9, 0xF1, 0xDB, 0x40, 0xA4, 0xA6, 0xAF]))
leds = [Pin(number, Pin.OUT) for number in range(10, 16)]
knob = ADC(26)
left, right = Pin(16, Pin.IN, Pin.PULL_UP), Pin(17, Pin.IN, Pin.PULL_UP)
words = ""
drawn = None


def lights(count):
    """How many of the six are on."""
    for number, led in enumerate(leds):
        led.value(number < count)


def say(text):
    """Puts a line under the eyes. say("") takes it away."""
    global words
    words = str(text)[:16]


def draw(_=None):
    global drawn
    look = (knob.read_u16() - 32768) * 11 // 32768
    now = look, left.value(), right.value(), words
    if now == drawn:
        return
    drawn = now
    screen.fill(0)
    for x, button in (38, left), (90, right):
        if button.value():
            screen.ellipse(x, 26, 20, 22, 1, True)
            screen.ellipse(x + look, 28, 8, 9, 0, True)
        else:
            screen.hline(x - 20, 28, 40, 1)
    screen.text(words, 64 - 4 * len(words), 56, 1)
    i2c.writeto(0x3C, b"\x00\x21\x00\x7f\x22\x00\x07")
    i2c.writeto(0x3C, buffer)


lights(3)
say("Hello")
Timer(period=100, callback=draw)
print('Try say("something"), lights(5), or any Python. The knob moves the eyes.')
