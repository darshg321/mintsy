// Reads a TMP117 over I2C once a second, as its datasheet says (SNOSD82, 7.5): who is it, then the temperature register.
// Nothing here comes from BoardSim: it is the program of an ordinary board.
#include <Wire.h>

const uint8_t TMP117 = 0x48;  // ADD0 at ground

int readRegister(uint8_t reg, uint16_t &value) {
  Wire.beginTransmission(TMP117);
  Wire.write(reg);
  if (int error = Wire.endTransmission(false)) return error;
  if (Wire.requestFrom(TMP117, (uint8_t)2) != 2) return 9;
  value = Wire.read() << 8;
  value |= Wire.read();
  return 0;
}

void setup() {
  Serial.begin(115200);
  Wire.begin(9, 8);  // SDA, SCL
}

void loop() {
  uint16_t id = 0, raw = 0;
  int error = readRegister(0x0F, id);
  if (!error) error = readRegister(0x00, raw);
  if (error) {
    Serial.printf("no sensor: %d\n", error);
  } else {
    Serial.printf("id %04x temperature %.4f\n", id, (int16_t)raw * 0.0078125);
  }
  delay(1000);
}
